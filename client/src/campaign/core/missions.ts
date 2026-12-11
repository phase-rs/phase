import {
  AI_DIFFICULTIES,
  type SelectableAiDifficulty,
} from "../../constants/ai";
import {
  MISSIONS,
  MISSION_CHAMPION_TIERS,
  MISSION_FALLBACK_GOLD,
  MISSION_MEDIUM_DIFFICULTY,
  MISSION_SLOTS,
  type MissionId,
  type MissionReward,
  type MissionPeriod,
  type TournamentTier,
} from "../config/campaignConfig";
import { hashSeed, pickOne } from "./rng";
import { grantBoosters } from "./sealed";
import { weekOfDay } from "./tournament";
import type { CampaignSave, MissionBoard, MissionEntry, TournamentPlacement } from "./types";

/** Something that happened in the campaign that a mission may count. */
export type MissionEvent =
  /** A quick match won to the end (never abandoned, tournament or training). `deckColors` is 0 when unknown. */
  | { type: "win"; difficulty: SelectableAiDifficulty; deckColors: number }
  | { type: "boosterOpened" }
  /** A card bought, from the daily shop or with a Wildcard. */
  | { type: "cardBought" }
  | { type: "recycled" }
  /** A tournament that ended; the only event that counts tournaments. */
  | { type: "tournamentFinished"; tier: TournamentTier; placement: TournamentPlacement | null };

const difficultyRank = (difficulty: SelectableAiDifficulty): number => AI_DIFFICULTIES.findIndex(({ id }) => id === difficulty);

/** Whether a mission of `id` counts `event`, and by how much (0 when it does not). */
function amountFor(id: MissionId, event: MissionEvent): number {
  const { kind } = MISSIONS[id];
  switch (event.type) {
    case "win":
      switch (kind) {
        case "wins":
          return 1;
        case "winsAboveMedium":
          return difficultyRank(event.difficulty) > difficultyRank(MISSION_MEDIUM_DIFFICULTY) ? 1 : 0;
        case "winsTwoColors":
          return event.deckColors === 2 ? 1 : 0;
        case "winsOneColor":
          return event.deckColors === 1 ? 1 : 0;
        default:
          return 0;
      }
    case "boosterOpened":
      return kind === "boostersOpened" ? 1 : 0;
    case "cardBought":
      return kind === "cardsBought" ? 1 : 0;
    case "recycled":
      return kind === "recycles" ? 1 : 0;
    case "tournamentFinished":
      switch (kind) {
        case "tournamentTopTwo":
          return event.placement === "final" || event.placement === "champion" ? 1 : 0;
        case "tournamentChampionGoldOrWeekly":
          return event.placement === "champion" && MISSION_CHAMPION_TIERS.includes(event.tier) ? 1 : 0;
        default:
          return 0;
      }
  }
}

/** Mission ids of a period and slot, in the order of {@link MISSIONS}. */
function candidates(period: MissionPeriod, slot: string): MissionId[] {
  return (Object.keys(MISSIONS) as MissionId[]).filter((id) => MISSIONS[id].period === period && MISSIONS[id].slot === slot);
}

/** Draws one mission per slot, fixed by the save id and the period (so a reload never re-rolls). */
export function drawMissions(saveId: string, period: MissionPeriod, periodKey: string): MissionEntry[] {
  return MISSION_SLOTS[period].map((slot) => ({
    id: pickOne(hashSeed(`${saveId}:missions:${period}:${periodKey}:${slot}`), candidates(period, slot)).value,
    progress: 0,
    claimed: false,
  }));
}

/**
 * Makes sure both boards belong to the period of `day` (a local `YYYY-MM-DD`). A board from an
 * earlier period is replaced by a new draw, and what was not collected is lost. Returns the same
 * save when nothing changes.
 */
export function refreshMissions(save: CampaignSave, day: string): CampaignSave {
  const week = weekOfDay(day);
  const board = save.missions;
  if (board.day === day && board.week === week) return save;
  const next: MissionBoard = {
    day,
    week,
    daily: board.day === day ? board.daily : drawMissions(save.id, "day", day),
    weekly: board.week === week ? board.weekly : drawMissions(save.id, "week", week),
  };
  return { ...save, missions: next };
}

/** Counts `event` on the boards of `day`. Progress stops at each mission's target. */
export function recordMissionEvent(save: CampaignSave, event: MissionEvent, day: string): CampaignSave {
  const fresh = refreshMissions(save, day);
  const advance = (entry: MissionEntry): MissionEntry => {
    const progress = Math.min(MISSIONS[entry.id].target, entry.progress + amountFor(entry.id, event));
    return progress === entry.progress ? entry : { ...entry, progress };
  };
  const daily = fresh.missions.daily.map(advance);
  const weekly = fresh.missions.weekly.map(advance);
  const unchanged = daily.every((e, i) => e === fresh.missions.daily[i]) && weekly.every((e, i) => e === fresh.missions.weekly[i]);
  return unchanged ? fresh : { ...fresh, missions: { ...fresh.missions, daily, weekly } };
}

export type MissionClaimRefusal = "no-mission" | "not-done" | "already-claimed";
export type MissionClaimResult =
  | { ok: true; save: CampaignSave; paid: { gold: number; boosters: number; wildcard: MissionReward["wildcard"] | null } }
  | { ok: false; reason: MissionClaimRefusal };

/**
 * Collects the prize of a finished mission. Booster prizes come from an edition drawn here from
 * `editions`; when there is none, {@link MISSION_FALLBACK_GOLD} is paid instead (reference spec,
 * section 13). A Wildcard has no edition, so it is always given.
 */
export function claimMission(
  save: CampaignSave,
  input: { period: MissionPeriod; index: number; day: string; editions: readonly string[] },
): MissionClaimResult {
  const fresh = refreshMissions(save, input.day);
  const list = input.period === "day" ? fresh.missions.daily : fresh.missions.weekly;
  const entry = list[input.index];
  if (!entry) return { ok: false, reason: "no-mission" };
  const mission = MISSIONS[entry.id];
  if (entry.claimed) return { ok: false, reason: "already-claimed" };
  if (entry.progress < mission.target) return { ok: false, reason: "not-done" };

  const reward: MissionReward = mission.reward;
  let gold = reward.gold ?? 0;
  const boosters = reward.boosters ?? 0;
  let next = fresh;
  let paidBoosters = 0;
  if (boosters > 0) {
    if (input.editions.length === 0) {
      gold += MISSION_FALLBACK_GOLD;
    } else {
      const edition = pickOne(hashSeed(`${save.id}:mission:${input.period}:${input.period === "day" ? fresh.missions.day : fresh.missions.week}:${input.index}`), input.editions).value;
      next = grantBoosters(next, Array<string>(boosters).fill(edition));
      paidBoosters = boosters;
    }
  }
  const wildcard = reward.wildcard ?? null;
  const marked = list.map((e, i) => (i === input.index ? { ...e, claimed: true } : e));
  const missions: MissionBoard = {
    ...next.missions,
    ...(input.period === "day" ? { daily: marked } : { weekly: marked }),
  };
  return {
    ok: true,
    save: {
      ...next,
      gold: next.gold + gold,
      wildcards: wildcard ? { ...next.wildcards, [wildcard]: next.wildcards[wildcard] + 1 } : next.wildcards,
      missions,
    },
    paid: { gold, boosters: paidBoosters, wildcard },
  };
}
