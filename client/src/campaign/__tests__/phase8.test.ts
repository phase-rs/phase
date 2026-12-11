import { describe, expect, it } from "vitest";

import { MISSIONS, MISSION_FALLBACK_GOLD, MISSION_SLOTS, SAVE_SCHEMA_VERSION, type MissionId } from "../config/campaignConfig";
import { deckColorCount, type CampaignDeck, type CardCatalog } from "../core/deck";
import type { EnemyDeck } from "../core/enemyDeck";
import { claimMission, drawMissions, recordMissionEvent, refreshMissions } from "../core/missions";
import { migrateSave } from "../core/migrations";
import { finishQuickMatch, startQuickMatch } from "../core/quickMatch";
import { assertValidSave, createCampaignSave } from "../core/save";
import { computeStats } from "../core/stats";
import { weekOfDay } from "../core/tournament";
import type { CampaignSave, MatchRecord } from "../core/types";

const DAY = "2026-03-04"; // a Wednesday
const WEEK = "2026-03-02";

const fresh = (): CampaignSave =>
  createCampaignSave({ id: "s1", name: "Camp", startEdition: "TST", now: "2026-01-01T00:00:00.000Z", seed: 1 });

/** A save whose boards hold exactly these missions, so a test does not depend on the draw. */
function withBoards(daily: MissionId[], weekly: MissionId[] = []): CampaignSave {
  return {
    ...fresh(),
    missions: {
      day: DAY,
      week: WEEK,
      daily: daily.map((id) => ({ id, progress: 0, claimed: false })),
      weekly: weekly.map((id) => ({ id, progress: 0, claimed: false })),
    },
  };
}

const progressOf = (save: CampaignSave, id: MissionId) =>
  [...save.missions.daily, ...save.missions.weekly].find((e) => e.id === id)?.progress;

describe("weekOfDay", () => {
  it("gives the Monday of the week of a calendar day", () => {
    expect(weekOfDay("2026-03-04")).toBe("2026-03-02");
    expect(weekOfDay("2026-03-02")).toBe("2026-03-02");
    expect(weekOfDay("2026-03-08")).toBe("2026-03-02");
    expect(weekOfDay("2026-03-09")).toBe("2026-03-09");
  });
});

describe("drawMissions", () => {
  it("draws one mission per slot, repeatable for the same save and period", () => {
    for (const period of ["day", "week"] as const) {
      const first = drawMissions("s1", period, "k");
      expect(drawMissions("s1", period, "k")).toEqual(first);
      expect(first.map((e) => MISSIONS[e.id].slot)).toEqual([...MISSION_SLOTS[period]]);
      first.forEach((e) => expect(MISSIONS[e.id].period).toBe(period));
    }
  });

  it("the weekly board has the extra tournament slot and the daily one does not", () => {
    expect(drawMissions("s1", "day", "k")).toHaveLength(3);
    expect(drawMissions("s1", "week", "k")).toHaveLength(4);
  });

  it("reaches every mission over many periods", () => {
    const seen = new Set<MissionId>();
    for (let i = 0; i < 300; i += 1) {
      drawMissions("s1", "day", `d${i}`).forEach((e) => seen.add(e.id));
      drawMissions("s1", "week", `w${i}`).forEach((e) => seen.add(e.id));
    }
    expect([...seen].sort()).toEqual(Object.keys(MISSIONS).sort());
  });
});

describe("refreshMissions", () => {
  it("draws both boards the first time and leaves the save alone afterwards", () => {
    const first = refreshMissions(fresh(), DAY);
    expect(first.missions).toMatchObject({ day: DAY, week: WEEK });
    expect(first.missions.daily).toHaveLength(3);
    expect(refreshMissions(first, DAY)).toBe(first);
  });

  it("a new day redraws the daily board and keeps the weekly one with its progress", () => {
    const board = withBoards(["dayWin2", "dayOneColor1", "dayBuy1"], ["weekWin8", "weekTwoColors3", "weekOpen5", "weekTopTwo"]);
    const played = recordMissionEvent(board, { type: "win", difficulty: "Medium", deckColors: 2 }, DAY);
    const next = refreshMissions(played, "2026-03-05");
    expect(next.missions.day).toBe("2026-03-05");
    expect(next.missions.daily.every((e) => e.progress === 0)).toBe(true);
    expect(next.missions.weekly).toEqual(played.missions.weekly);
  });

  it("a new week redraws the weekly board and loses what was not collected", () => {
    const board = withBoards(["dayWin2"], ["weekWin8"]);
    const done: CampaignSave = { ...board, missions: { ...board.missions, weekly: [{ id: "weekWin8", progress: 8, claimed: false }] } };
    const next = refreshMissions(done, "2026-03-09");
    expect(next.missions.week).toBe("2026-03-09");
    expect(next.missions.weekly.every((e) => e.progress === 0 && !e.claimed)).toBe(true);
    expect(next.gold).toBe(done.gold);
  });
});

describe("recordMissionEvent", () => {
  it("counts wins for the fight missions, stopping at the target", () => {
    let save = withBoards(["dayWin2"], ["weekWin8"]);
    for (let i = 0; i < 12; i += 1) save = recordMissionEvent(save, { type: "win", difficulty: "Easy", deckColors: 2 }, DAY);
    expect(progressOf(save, "dayWin2")).toBe(2);
    expect(progressOf(save, "weekWin8")).toBe(8);
  });

  it("counts a win above Medium only for Hard and Very Hard", () => {
    const board = withBoards(["dayWinHard1"], ["weekWinHard3"]);
    const after = (difficulty: "VeryEasy" | "Easy" | "Medium" | "Hard" | "VeryHard") =>
      progressOf(recordMissionEvent(board, { type: "win", difficulty, deckColors: 2 }, DAY), "dayWinHard1");
    expect(after("VeryEasy")).toBe(0);
    expect(after("Easy")).toBe(0);
    expect(after("Medium")).toBe(0);
    expect(after("Hard")).toBe(1);
    expect(after("VeryHard")).toBe(1);
  });

  it("counts deck missions by the number of colors, and ignores an unknown or larger count", () => {
    const board = withBoards(["dayTwoColors2", "dayOneColor1"]);
    const run = (deckColors: number) => recordMissionEvent(board, { type: "win", difficulty: "Medium", deckColors }, DAY);
    expect([progressOf(run(2), "dayTwoColors2"), progressOf(run(2), "dayOneColor1")]).toEqual([1, 0]);
    expect([progressOf(run(1), "dayTwoColors2"), progressOf(run(1), "dayOneColor1")]).toEqual([0, 1]);
    for (const colors of [0, 3, 5]) {
      expect([progressOf(run(colors), "dayTwoColors2"), progressOf(run(colors), "dayOneColor1")]).toEqual([0, 0]);
    }
  });

  it("counts the economy events on their own missions", () => {
    const board = withBoards(["dayOpen2", "dayBuy1", "dayRecycle1"]);
    const row = (save: CampaignSave) => [progressOf(save, "dayOpen2"), progressOf(save, "dayBuy1"), progressOf(save, "dayRecycle1")];
    expect(row(recordMissionEvent(board, { type: "boosterOpened" }, DAY))).toEqual([1, 0, 0]);
    expect(row(recordMissionEvent(board, { type: "cardBought" }, DAY))).toEqual([0, 1, 0]);
    expect(row(recordMissionEvent(board, { type: "recycled" }, DAY))).toEqual([0, 0, 1]);
  });

  it("tournament missions count only finished tournaments: top two, or a Gold/weekly title", () => {
    const board = withBoards([], ["weekTopTwo", "weekChampion"]);
    const row = (tier: "bronze" | "gold" | "weekly", placement: "quarter" | "semi" | "final" | "champion") => {
      const out = recordMissionEvent(board, { type: "tournamentFinished", tier, placement }, DAY);
      return [progressOf(out, "weekTopTwo"), progressOf(out, "weekChampion")];
    };
    expect(row("bronze", "semi")).toEqual([0, 0]);
    expect(row("bronze", "final")).toEqual([1, 0]);
    expect(row("bronze", "champion")).toEqual([1, 0]);
    expect(row("gold", "champion")).toEqual([1, 1]);
    expect(row("weekly", "champion")).toEqual([1, 1]);
    expect(row("gold", "final")).toEqual([1, 0]);
    expect(progressOf(recordMissionEvent(board, { type: "win", difficulty: "Hard", deckColors: 2 }, DAY), "weekTopTwo")).toBe(0);
  });

  it("redraws a stale board before counting, so an event never lands on an expired mission", () => {
    const next = recordMissionEvent(withBoards(["dayWin2"]), { type: "boosterOpened" }, "2026-03-05");
    expect(next.missions.day).toBe("2026-03-05");
  });
});

describe("claimMission", () => {
  const finished = (save: CampaignSave, period: "day" | "week", index: number): CampaignSave => {
    const list = period === "day" ? save.missions.daily : save.missions.weekly;
    const marked = list.map((e, i) => (i === index ? { ...e, progress: MISSIONS[e.id].target } : e));
    return { ...save, missions: { ...save.missions, ...(period === "day" ? { daily: marked } : { weekly: marked }) } };
  };

  it("pays gold, once", () => {
    const save = finished(withBoards(["dayWin2"]), "day", 0);
    const out = claimMission(save, { period: "day", index: 0, day: DAY, editions: ["TST"] });
    if (!out.ok) throw new Error(out.reason);
    expect(out.save.gold).toBe(save.gold + 180);
    expect(out.save.missions.daily[0].claimed).toBe(true);
    expect(claimMission(out.save, { period: "day", index: 0, day: DAY, editions: ["TST"] })).toEqual({ ok: false, reason: "already-claimed" });
  });

  it("refuses an unfinished or unknown mission", () => {
    const save = withBoards(["dayWin2"]);
    expect(claimMission(save, { period: "day", index: 0, day: DAY, editions: ["TST"] })).toEqual({ ok: false, reason: "not-done" });
    expect(claimMission(save, { period: "day", index: 5, day: DAY, editions: ["TST"] })).toEqual({ ok: false, reason: "no-mission" });
  });

  it("pays a Wildcard of the mission's rarity", () => {
    const save = finished(withBoards(["dayOpen2"]), "day", 0);
    const out = claimMission(save, { period: "day", index: 0, day: DAY, editions: ["TST"] });
    if (!out.ok) throw new Error(out.reason);
    expect(out.save.wildcards.uncommon).toBe(save.wildcards.uncommon + 1);
    expect(out.save.wildcards.common).toBe(save.wildcards.common);
  });

  it("pays closed boosters of a drawn edition, plus the Wildcard of the champion mission", () => {
    const save = finished(withBoards([], ["weekChampion"]), "week", 0);
    const editions = ["AAA", "BBB", "CCC"];
    const out = claimMission(save, { period: "week", index: 0, day: DAY, editions });
    if (!out.ok) throw new Error(out.reason);
    const added = out.save.sealedBoosters.slice(save.sealedBoosters.length);
    expect(added).toHaveLength(2);
    expect(new Set(added.map((b) => b.setCode)).size).toBe(1);
    expect(out.save.wildcards.rare).toBe(save.wildcards.rare + 1);
    // Repeatable: the same save and mission always draw the same edition.
    const again = claimMission(save, { period: "week", index: 0, day: DAY, editions });
    expect(again.ok && again.save.sealedBoosters.slice(save.sealedBoosters.length).map((b) => b.setCode)).toEqual(added.map((b) => b.setCode));
  });

  it("pays the fallback gold when there is no edition to draw a booster from", () => {
    const save = finished(withBoards(["dayOneColor1"]), "day", 0);
    const out = claimMission(save, { period: "day", index: 0, day: DAY, editions: [] });
    if (!out.ok) throw new Error(out.reason);
    expect(out.save.gold).toBe(save.gold + MISSION_FALLBACK_GOLD);
    expect(out.save.sealedBoosters).toHaveLength(save.sealedBoosters.length);
  });
});

describe("missions through the match settle", () => {
  const enemy: EnemyDeck = {
    setCode: "TST",
    colors: ["W", "U"],
    cards: [{ key: "TST:1", name: "C1", rarity: "common" }],
    basics: { Plains: 17, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 },
  };
  const play = (save: CampaignSave, result: "win" | "loss", abandoned = false) => {
    const begun = startQuickMatch(save, { id: "g1", startedAt: `${DAY}T10:00:00.000Z`, difficulty: "Hard", deckId: "d1", deckName: "Deck", deckColors: 2, enemy });
    return finishQuickMatch(begun, { matchId: "g1", result, endedAt: `${DAY}T10:30:00.000Z`, day: DAY, abandoned, stats: null }).save;
  };

  it("a won quick match counts for the fight and deck missions", () => {
    const save = play(withBoards(["dayWin2", "dayWinHard1", "dayTwoColors2"]), "win");
    expect([progressOf(save, "dayWin2"), progressOf(save, "dayWinHard1"), progressOf(save, "dayTwoColors2")]).toEqual([1, 1, 1]);
  });

  it("a lost or abandoned match counts for nothing", () => {
    const board = withBoards(["dayWin2"]);
    expect(progressOf(play(board, "loss"), "dayWin2")).toBe(0);
    expect(progressOf(play(board, "win", true), "dayWin2")).toBe(0);
  });
});

describe("deckColorCount", () => {
  const catalog: CardCatalog = {
    "TST:1": { key: "TST:1", setCode: "TST", name: "White", rarity: "common" },
    "TST:2": { key: "TST:2", setCode: "TST", name: "Blue", rarity: "common" },
    "TST:3": { key: "TST:3", setCode: "TST", name: "Red", rarity: "common" },
    "TST:4": { key: "TST:4", setCode: "TST", name: "Cave", rarity: "common" },
  };
  const costs: Record<string, { manaCost: string; isLand: boolean }> = {
    White: { manaCost: "{1}{W}", isLand: false },
    Blue: { manaCost: "{U}{U}", isLand: false },
    Red: { manaCost: "{2}{R}", isLand: false },
    Cave: { manaCost: "", isLand: true },
  };
  const facts = (name: string) => costs[name] ?? null;
  const deck = (main: Record<string, number>): CampaignDeck => ({
    id: "d", name: "D", format: "limited", main, side: {}, basics: { Plains: 0, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 },
  });

  it("counts the colors of the spells, ignoring lands", () => {
    expect(deckColorCount(deck({ "TST:1": 4 }), catalog, facts)).toBe(1);
    expect(deckColorCount(deck({ "TST:1": 4, "TST:2": 4, "TST:4": 2 }), catalog, facts)).toBe(2);
    expect(deckColorCount(deck({ "TST:1": 1, "TST:2": 1, "TST:3": 1 }), catalog, facts)).toBe(3);
  });

  it("is 0 when any card's facts are unknown, so a guess never counts", () => {
    expect(deckColorCount(deck({ "TST:1": 4, "TST:9": 1 }), catalog, facts)).toBe(0);
    expect(deckColorCount(deck({ "TST:1": 4 }), catalog, () => null)).toBe(0);
  });
});

describe("computeStats", () => {
  const record = (n: number, result: "win" | "loss", over: Partial<MatchRecord> = {}): MatchRecord => ({
    id: `g${n}`, endedAt: `2026-03-0${(n % 9) + 1}T10:00:00.000Z`, result, abandoned: false, deckId: "d1", deckName: "Deck A", format: "limited",
    enemySet: "TST", enemyColors: ["W", "U"], difficulty: "Medium", tournament: false,
    gold: { base: 0, firstWin: 0, objectives: 0, multiplier: 1, total: result === "win" ? 270 : 60 },
    stats: null, objectives: [], spoilsOffered: false, ...over,
  });
  const catalog: CardCatalog = {
    "TST:1": { key: "TST:1", setCode: "TST", name: "C1", rarity: "common" },
    "TST:20": { key: "TST:20", setCode: "TST", name: "R1", rarity: "rare" },
    "TST:22": { key: "TST:22", setCode: "TST", name: "M1", rarity: "mythic" },
    "OTH:5": { key: "OTH:5", setCode: "OTH", name: "O5", rarity: "rare" },
  };
  const base = (history: MatchRecord[]): CampaignSave => ({
    ...fresh(),
    history,
    decks: [{ id: "d1", name: "Deck A", format: "limited", main: { "TST:1": 4, "TST:20": 2 }, side: {}, basics: { Plains: 0, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 } }],
    inventory: { "TST:1": 4, "TST:20": 1, "TST:20:foil": 1, "TST:22": 1, "OTH:5": 3 },
    counters: { ...fresh().counters, boostersOpened: 7 },
  });

  it("is empty before the first match", () => {
    expect(computeStats(base([]), catalog)).toMatchObject({ played: 0, wins: 0, winRate: null, currentStreak: 0, bestStreak: 0, totalGold: 0, topCards: [] });
  });

  it("counts matches, wins and the rate", () => {
    const stats = computeStats(base([record(1, "win"), record(2, "loss"), record(3, "win"), record(4, "win")]), catalog);
    expect(stats).toMatchObject({ played: 4, wins: 3, winRate: 0.75, totalGold: 270 * 3 + 60 });
  });

  it("reads streaks from the newest match back (history is newest first)", () => {
    const history = [record(1, "win"), record(2, "win"), record(3, "loss"), record(4, "win"), record(5, "win"), record(6, "win"), record(7, "loss")];
    expect(computeStats(base(history), catalog)).toMatchObject({ currentStreak: 2, bestStreak: 3 });
    expect(computeStats(base([record(1, "loss"), record(2, "win")]), catalog)).toMatchObject({ currentStreak: 0, bestStreak: 1 });
  });

  it("splits the rate by deck and by enemy color", () => {
    const stats = computeStats(
      base([
        record(1, "win"),
        record(2, "loss", { deckName: "Deck B", enemyColors: ["W"] }),
        record(3, "win", { deckName: "Deck B", enemyColors: ["R"] }),
      ]),
      catalog,
    );
    expect(stats.byDeck).toEqual([{ label: "Deck B", played: 2, wins: 1 }, { label: "Deck A", played: 1, wins: 1 }]);
    expect(stats.byEnemyColor).toEqual([
      { label: "W", played: 2, wins: 1 },
      { label: "R", played: 1, wins: 1 },
      { label: "U", played: 1, wins: 1 },
    ]);
  });

  it("lists the cards most used in winning decks, ignoring lost matches and deleted decks", () => {
    const stats = computeStats(base([record(1, "win"), record(2, "win"), record(3, "loss"), record(4, "win", { deckId: "gone" })]), catalog);
    expect(stats.topCards).toEqual([
      { key: "TST:1", name: "C1", copies: 8 },
      { key: "TST:20", name: "R1", copies: 4 },
    ]);
  });

  it("reports boosters opened, rares and mythics owned (foils included) and cards by edition", () => {
    const stats = computeStats(base([]), catalog);
    expect(stats.boostersOpened).toBe(7);
    expect(stats.rareOwned).toBe(2 + 3);
    expect(stats.mythicOwned).toBe(1);
    expect(stats.byEdition).toEqual([
      { setCode: "TST", copies: 7, unique: 4 },
      { setCode: "OTH", copies: 3, unique: 1 },
    ]);
  });
});

describe("save v9", () => {
  it("a new save is valid and starts with empty boards", () => {
    const save = fresh();
    expect(save.schemaVersion).toBe(SAVE_SCHEMA_VERSION);
    expect(save.missions).toEqual({ day: "", week: "", daily: [], weekly: [] });
    expect(() => assertValidSave(save)).not.toThrow();
  });

  it("migrates a v8 save, giving it empty boards and a color count of 0 on the match in progress", () => {
    const { missions: _missions, ...rest } = withBoards([]);
    const enemy = { setCode: "TST", colors: ["W"], cards: [], basics: { Plains: 0, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 } };
    const old = {
      ...rest,
      schemaVersion: 8,
      activeMatch: { id: "g1", startedAt: "2026-01-02T10:00:00.000Z", difficulty: "Medium", deckId: "d1", deckName: "D", enemy, objectives: [], tournament: null },
    };
    const migrated = migrateSave(old);
    expect(migrated.schemaVersion).toBe(SAVE_SCHEMA_VERSION);
    expect(migrated.missions).toEqual({ day: "", week: "", daily: [], weekly: [] });
    expect((migrated.activeMatch as { deckColors: number }).deckColors).toBe(0);
    expect(() => assertValidSave(migrated)).not.toThrow();
  });

  it("rejects a board with a mission of the wrong period or progress past the target", () => {
    const base = withBoards(["dayWin2"]);
    const wrongPeriod = { ...base, missions: { ...base.missions, daily: [{ id: "weekWin8", progress: 0, claimed: false }] } };
    const overTarget = { ...base, missions: { ...base.missions, daily: [{ id: "dayWin2", progress: 9, claimed: false }] } };
    expect(() => assertValidSave(wrongPeriod)).toThrow();
    expect(() => assertValidSave(overTarget)).toThrow();
    expect(() => assertValidSave(base)).not.toThrow();
  });
});
