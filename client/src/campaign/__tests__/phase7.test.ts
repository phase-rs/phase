import { describe, expect, it } from "vitest";

import { SAVE_SCHEMA_VERSION, TOURNAMENTS, TOURNAMENT_NAMES, TOURNAMENT_ROUNDS, TOURNAMENT_SIZE, type TournamentTier } from "../config/campaignConfig";
import type { EnemyDeck } from "../core/enemyDeck";
import { migrateSave } from "../core/migrations";
import { finishQuickMatch, expireStaleMatch } from "../core/quickMatch";
import { assertValidSave, createCampaignSave } from "../core/save";
import {
  createTournament,
  daysUntilNextWeek,
  pendingRoundIndex,
  playerOpponentSeat,
  resolveRound,
  tierAvailable,
  tournamentChampion,
  tournamentPrize,
  weekIndex,
  weekStart,
  weeklyFormat,
} from "../core/tournament";
import { closeTournament, enterTournament, startTournamentMatch } from "../core/tournamentPlay";
import type { CampaignSave, Tournament } from "../core/types";

const enemy: EnemyDeck = {
  setCode: "TST",
  colors: ["W", "U"],
  cards: [{ key: "TST:1", name: "C1", rarity: "common" }],
  basics: { Plains: 9, Island: 8, Swamp: 0, Mountain: 0, Forest: 0 },
};

const rich = (gold = 5000): CampaignSave => ({
  ...createCampaignSave({ id: "s1", name: "Camp", startEdition: "TST", now: "2026-01-01T00:00:00.000Z", seed: 1 }),
  gold,
});

const entry = (tier: TournamentTier = "silver") => ({
  tier, deckId: "d1", deckName: "Deck", now: "2026-03-04T10:00:00.000Z", day: "2026-03-04", weekStart: "2026-03-02", deckFormat: "limited" as const, prizeEdition: "TST",
});

const entered = (tier: TournamentTier = "silver", gold = 5000): CampaignSave => {
  const out = enterTournament(rich(gold), entry(tier));
  if (!out.ok) throw new Error(out.reason);
  return out.save;
};

/** Plays the player's matches one after the other with the given results. */
function play(save: CampaignSave, results: boolean[]): CampaignSave {
  let current = save;
  results.forEach((won, i) => {
    const started = startTournamentMatch(current, { id: `m${i}`, startedAt: "2026-03-04T10:00:00.000Z", enemy });
    if (!started) throw new Error("no round");
    current = finishQuickMatch(started, {
      matchId: `m${i}`, result: won ? "win" : "loss", endedAt: "2026-03-04T10:30:00.000Z", day: "2026-03-04", abandoned: false, stats: null,
    }).save;
  });
  return current;
}

describe("weeks", () => {
  it("weekStart is the Monday of the local week, Monday to Sunday", () => {
    expect(weekStart(new Date(2026, 2, 4))).toBe("2026-03-02"); // Wednesday
    expect(weekStart(new Date(2026, 2, 2))).toBe("2026-03-02"); // Monday
    expect(weekStart(new Date(2026, 2, 8))).toBe("2026-03-02"); // Sunday
    expect(weekStart(new Date(2026, 2, 9))).toBe("2026-03-09");
    expect(weekStart(new Date(2026, 0, 1))).toBe("2025-12-29"); // across the year
  });

  it("weekIndex is the same inside a week and grows by one each week", () => {
    expect(weekIndex(new Date(2026, 2, 2))).toBe(weekIndex(new Date(2026, 2, 8)));
    expect(weekIndex(new Date(2026, 2, 9))).toBe(weekIndex(new Date(2026, 2, 2)) + 1);
  });

  it("counts the days left until the next Monday", () => {
    expect(daysUntilNextWeek(new Date(2026, 2, 2))).toBe(7);
    expect(daysUntilNextWeek(new Date(2026, 2, 8))).toBe(1);
  });
});

describe("weeklyFormat", () => {
  const formats = ["limited", "expanded", "standard", "pioneer", "modern", "pauper", "brawl"] as const;

  it("shows every format once per cycle and never the same one two weeks running", () => {
    let previous = "";
    for (let cycle = 0; cycle < 60; cycle += 1) {
      const week = Array.from({ length: formats.length }, (_, i) => weeklyFormat(cycle * formats.length + i, formats));
      expect([...week].sort()).toEqual([...formats].sort());
      expect(week[0]).not.toBe(previous);
      week.forEach((format, i) => i > 0 && expect(format).not.toBe(week[i - 1]));
      previous = week[week.length - 1];
    }
  });

  it("is the same for everyone (no save in the seed) and handles a one-format list", () => {
    expect(weeklyFormat(1234, formats)).toBe(weeklyFormat(1234, formats));
    expect(["limited", "expanded"]).toContain(weeklyFormat(1234));
    expect(weeklyFormat(1234)).toBe(weeklyFormat(1234, ["limited", "expanded"]));
    expect(weeklyFormat(5, ["only"])).toBe("only");
  });

  it("avoids the repeat even with two formats", () => {
    for (let i = 0; i < 40; i += 1) expect(weeklyFormat(i, ["a", "b"])).not.toBe(weeklyFormat(i + 1, ["a", "b"]));
  });
});

describe("tierAvailable", () => {
  const days = { bronze: "2026-03-04", silver: "", gold: "", weekly: "2026-03-02" };
  it("a daily tier is blocked for the rest of the same day, the weekly one for the week", () => {
    expect(tierAvailable(days, "bronze", "2026-03-04", "2026-03-02")).toBe(false);
    expect(tierAvailable(days, "bronze", "2026-03-05", "2026-03-02")).toBe(true);
    expect(tierAvailable(days, "silver", "2026-03-04", "2026-03-02")).toBe(true);
    expect(tierAvailable(days, "weekly", "2026-03-08", "2026-03-02")).toBe(false);
    expect(tierAvailable(days, "weekly", "2026-03-09", "2026-03-09")).toBe(true);
  });
});

describe("createTournament", () => {
  const make = (number = 0) => createTournament({ saveId: "s1", tier: "bronze", number, startedAt: "x", deckId: "d", deckName: "D", format: "limited", prizeEdition: "TST" });

  it("seats the player and seven distinct generated names, paired in order", () => {
    const t = make();
    expect(t.seats).toHaveLength(TOURNAMENT_SIZE);
    expect(t.seats.filter((s) => s === null)).toHaveLength(1);
    expect(t.seats[t.playerSeat]).toBeNull();
    const names = t.seats.filter((s): s is string => s !== null);
    expect(new Set(names).size).toBe(7);
    names.forEach((name) => expect(TOURNAMENT_NAMES).toContain(name));
    expect(t.rounds).toEqual([{ pairs: [[0, 1], [2, 3], [4, 5], [6, 7]], winners: [] }]);
    expect(pendingRoundIndex(t)).toBe(0);
  });

  it("is repeatable and changes with the tournament number", () => {
    expect(make(3)).toEqual(make(3));
    expect(make(3).seats).not.toEqual(make(4).seats);
  });

  it("the player has an opponent in the first round", () => {
    const t = make();
    const rival = playerOpponentSeat(t);
    expect(rival).not.toBeNull();
    expect(t.seats[rival!]).not.toBeNull();
  });
});

describe("resolveRound", () => {
  const fresh = () => createTournament({ saveId: "s1", tier: "gold", number: 0, startedAt: "x", deckId: "d", deckName: "D", format: "limited", prizeEdition: "TST" });

  it("a win moves on to a round with half the tables and the player in it", () => {
    let t = fresh();
    t = resolveRound("s1", t, true);
    expect(t.status).toBe("playing");
    expect(t.rounds[0].winners).toHaveLength(4);
    expect(t.rounds[0].winners).toContain(t.playerSeat);
    expect(t.rounds[1].pairs).toHaveLength(2);
    expect(t.rounds[1].pairs.flat()).toContain(t.playerSeat);
    expect(pendingRoundIndex(t)).toBe(1);
  });

  it("winning every round makes the player champion", () => {
    let t = fresh();
    for (let i = 0; i < TOURNAMENT_ROUNDS; i += 1) t = resolveRound("s1", t, true);
    expect(t.status).toBe("finished");
    expect(t.placement).toBe("champion");
    expect(tournamentChampion(t)).toBeNull(); // null is the player
    expect(pendingRoundIndex(t)).toBeNull();
  });

  it.each([
    [0, "quarter"],
    [1, "semi"],
    [2, "final"],
  ] as const)("losing in round %i places the player %s and plays out the rest", (lossRound, placement) => {
    let t = fresh();
    for (let i = 0; i < lossRound; i += 1) t = resolveRound("s1", t, true);
    t = resolveRound("s1", t, false);
    expect(t.status).toBe("finished");
    expect(t.placement).toBe(placement);
    expect(t.rounds).toHaveLength(TOURNAMENT_ROUNDS);
    expect(t.rounds[TOURNAMENT_ROUNDS - 1].winners).toHaveLength(1);
    expect(tournamentChampion(t)).not.toBeNull();
    expect(t.rounds[lossRound].winners).not.toContain(t.playerSeat);
  });

  it("is repeatable and does nothing to a finished tournament", () => {
    const t = resolveRound("s1", fresh(), false);
    expect(resolveRound("s1", fresh(), false)).toEqual(t);
    expect(resolveRound("s1", t, true)).toBe(t);
  });

  it("other tables are about a coin flip over many tournaments", () => {
    let firstWins = 0;
    const runs = 400;
    for (let n = 0; n < runs; n += 1) {
      const t = resolveRound("s1", createTournament({ saveId: "s1", tier: "gold", number: n, startedAt: "x", deckId: "d", deckName: "D", format: "limited", prizeEdition: "TST" }), true);
      const table = t.rounds[0].pairs.findIndex((p) => !p.includes(t.playerSeat));
      if (t.rounds[0].winners[table] === t.rounds[0].pairs[table][0]) firstWins += 1;
    }
    expect(firstWins / runs).toBeGreaterThan(0.4);
    expect(firstWins / runs).toBeLessThan(0.6);
  });
});

describe("tournamentPrize", () => {
  it("pays the table of the reference for every tier and placement", () => {
    expect(tournamentPrize("bronze", "champion")).toEqual({ gold: 1080, boosters: 1 });
    expect(tournamentPrize("bronze", "final")).toEqual({ gold: 540, boosters: 0 });
    expect(tournamentPrize("bronze", "semi")).toEqual({ gold: 270, boosters: 0 });
    expect(tournamentPrize("silver", "champion")).toEqual({ gold: 1920, boosters: 2 });
    expect(tournamentPrize("gold", "semi")).toEqual({ gold: 840, boosters: 0 });
    expect(tournamentPrize("weekly", "champion")).toEqual({ gold: 4800, boosters: 4 });
    expect(tournamentPrize("weekly", "final")).toEqual({ gold: 2400, boosters: 1 });
  });

  it("a first-round loss pays nothing", () => {
    for (const tier of Object.keys(TOURNAMENTS) as TournamentTier[]) expect(tournamentPrize(tier, "quarter")).toEqual({ gold: 0, boosters: 0 });
  });
});

describe("enterTournament", () => {
  it("takes the fee at once, numbers the tournament and blocks the tier for the period", () => {
    const save = entered("silver");
    expect(save.gold).toBe(5000 - 400);
    expect(save.counters.tournaments).toBe(1);
    expect(save.tournament?.tier).toBe("silver");
    expect(save.tournamentDays.silver).toBe("2026-03-04");
    expect(() => assertValidSave(save)).not.toThrow();
  });

  it("the weekly tier records the Monday of the week", () => {
    expect(entered("weekly").tournamentDays.weekly).toBe("2026-03-02");
  });

  it("refuses without gold, twice in the period, while one is running or a match is in progress", () => {
    expect(enterTournament(rich(100), entry("bronze"))).toEqual({ ok: false, reason: "not-enough-gold" });
    const save = entered("bronze");
    expect(enterTournament(save, entry("silver"))).toEqual({ ok: false, reason: "tournament-active" });
    const finished = play(save, [false]);
    expect(enterTournament(finished, entry("bronze"))).toEqual({ ok: false, reason: "already-entered" });
    expect(enterTournament(finished, entry("silver")).ok).toBe(true);
    const withMatch = { ...rich(), activeMatch: startTournamentMatch(entered("bronze"), { id: "x", startedAt: "y", enemy })!.activeMatch };
    expect(enterTournament(withMatch, entry("gold"))).toEqual({ ok: false, reason: "match-in-progress" });
  });
});

describe("tournament matches", () => {
  it("start with the tier's difficulty, no objectives, and refuse a second match", () => {
    const save = entered("gold");
    const started = startTournamentMatch(save, { id: "m0", startedAt: "2026-03-04T10:00:00.000Z", enemy })!;
    expect(started.activeMatch).toMatchObject({ difficulty: "Hard", objectives: [], tournament: { id: save.tournament!.id, round: 0 } });
    expect(startTournamentMatch(started, { id: "m1", startedAt: "2026-03-04T10:00:00.000Z", enemy })).toBeNull();
    expect(() => assertValidSave(started)).not.toThrow();
  });

  it("pay no gold of their own, are marked in the history and do not count as quick matches", () => {
    const save = entered("silver");
    const after = play(save, [true]);
    expect(after.gold).toBe(save.gold);
    expect(after.history[0]).toMatchObject({ tournament: true, result: "win", gold: { total: 0 }, spoilsOffered: false });
    expect(after.quick.lastFirstWinDay).toBe("");
    expect(after.pendingSpoils).toEqual([]);
    expect(after.tournament?.status).toBe("playing");
    expect(after.activeMatch).toBeNull();
  });

  it("a champion gets the gold and closed boosters of the prize edition", () => {
    const save = entered("silver");
    const after = play(save, [true, true, true]);
    expect(after.tournament).toMatchObject({ status: "finished", placement: "champion", prize: { gold: 1920, boosters: 2 } });
    expect(after.gold).toBe(save.gold + 1920);
    expect(after.sealedBoosters.length).toBe(save.sealedBoosters.length + 2);
    expect(after.sealedBoosters.slice(-2).every((b) => b.setCode === "TST" && !b.kit)).toBe(true);
    expect(() => assertValidSave(after)).not.toThrow();
  });

  it("losing in the semifinal pays the semifinal prize and no boosters", () => {
    const save = entered("gold");
    const after = play(save, [true, false]);
    expect(after.tournament).toMatchObject({ placement: "semi", prize: { gold: 840, boosters: 0 } });
    expect(after.gold).toBe(save.gold + 840);
  });

  it("losing the first round pays nothing", () => {
    const save = entered("silver");
    const after = play(save, [false]);
    expect(after.tournament).toMatchObject({ placement: "quarter", prize: { gold: 0, boosters: 0 } });
    expect(after.gold).toBe(save.gold);
  });

  it("leaving or letting 3 hours pass eliminates the player", () => {
    const started = startTournamentMatch(entered("silver"), { id: "m0", startedAt: "2026-03-04T10:00:00.000Z", enemy })!;
    const expired = expireStaleMatch(started, "2026-03-04T13:00:01.000Z", "2026-03-04");
    expect(expired.tournament).toMatchObject({ status: "finished", placement: "quarter" });
    expect(expired.history[0]).toMatchObject({ abandoned: true, tournament: true });
    const left = finishQuickMatch(started, { matchId: "m0", result: "win", endedAt: "z", day: "d", abandoned: true, stats: null }).save;
    expect(left.tournament?.placement).toBe("quarter");
  });

  it("settling twice changes nothing", () => {
    const started = startTournamentMatch(entered("silver"), { id: "m0", startedAt: "z", enemy })!;
    const input = { matchId: "m0", result: "win" as const, endedAt: "z", day: "d", abandoned: false, stats: null };
    const once = finishQuickMatch(started, input).save;
    expect(finishQuickMatch(once, input).save).toBe(once);
  });

  it("a finished tournament can be closed, and only a finished one", () => {
    const playing = entered("silver");
    expect(closeTournament(playing, "n")).toBe(playing);
    const done = play(playing, [false]);
    expect(closeTournament(done, "n").tournament).toBeNull();
  });
});

describe("save v8", () => {
  it("migrates a v7 save", () => {
    const { tournament: _t, tournamentDays: _d, ...rest } = rich();
    const v7 = { ...rest, schemaVersion: 7, counters: { boostersCreated: 0, boostersOpened: 0, recycles: 0 } };
    const migrated = migrateSave(v7);
    expect(migrated.schemaVersion).toBe(SAVE_SCHEMA_VERSION);
    expect(migrated.tournament).toBeNull();
    expect(migrated.tournamentDays).toEqual({ bronze: "", silver: "", gold: "", weekly: "" });
    expect((migrated.counters as { tournaments: number }).tournaments).toBe(0);
    expect(() => assertValidSave(migrated)).not.toThrow();
  });

  it("rejects a broken tournament", () => {
    const save = entered("silver");
    const bad = (patch: Partial<Tournament>) => ({ ...save, tournament: { ...save.tournament!, ...patch } });
    expect(() => assertValidSave(bad({ seats: ["a", null] }))).toThrow();
    expect(() => assertValidSave(bad({ tier: "platinum" as TournamentTier }))).toThrow();
    expect(() => assertValidSave(bad({ rounds: [] }))).toThrow();
    expect(() => assertValidSave({ ...save, tournamentDays: { bronze: "" } })).toThrow();
  });
});
