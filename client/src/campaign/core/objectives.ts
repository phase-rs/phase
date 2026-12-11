import {
  LIMITED_STARTING_LIFE,
  OBJECTIVES,
  OBJECTIVE_DRAW_LEVELS,
  OBJECTIVE_REWARDS,
  WILDCARD_RARITIES,
  type ObjectiveId,
} from "../config/campaignConfig";
import { hashSeed, nextFloat, pickOne } from "./rng";
import type { MatchResult, MatchStats, ObjectiveOutcome, ObjectiveReward, WildcardRarity } from "./types";

const OBJECTIVE_IDS = Object.keys(OBJECTIVES) as ObjectiveId[];

/**
 * Draws the two objectives of a match (reference spec, section 12): the first
 * from the easy/medium ones, the second from the medium/hard ones, never from
 * the same family. Same seed, same pair.
 */
export function drawObjectives(seed: number): ObjectiveId[] {
  let state = seed;
  const drawn: ObjectiveId[] = [];
  for (const levels of OBJECTIVE_DRAW_LEVELS) {
    const usedFamilies = drawn.map((id) => OBJECTIVES[id].family);
    const pool = OBJECTIVE_IDS.filter(
      (id) => (levels as readonly string[]).includes(OBJECTIVES[id].level) && !usedFamilies.includes(OBJECTIVES[id].family),
    );
    const pick = pickOne(state, pool);
    state = pick.state;
    drawn.push(pick.value);
  }
  return drawn;
}

/**
 * `met`: the condition holds right now ("valendo"; it pays if the match is won).
 * `pending`: not reached yet but still possible. `lost`: can no longer be reached.
 */
export type ObjectiveState = "met" | "pending" | "lost";

export interface ObjectiveProgress {
  current: number;
  target: number;
  state: ObjectiveState;
}

/**
 * Progress of one objective from the numbers read so far (works mid-game and
 * at the end). Turns are the game's turn counter, shared by both players.
 */
export function objectiveProgress(id: ObjectiveId, stats: MatchStats): ObjectiveProgress {
  const { kind, target } = OBJECTIVES[id];
  switch (kind) {
    case "winBeforeTurn":
      return { current: stats.turns, target, state: stats.turns < target ? "met" : "lost" };
    case "bigSpells":
      return counted(stats.bigSpellsCast, target);
    case "spells":
      return counted(stats.spellsCast, target);
    case "finishLife":
      return { current: stats.finalLife, target, state: stats.finalLife >= target ? "met" : "pending" };
    case "noLifeLost": {
      // Life lost to something other than damage is not an event we read; a total below the
      // starting life with no damage means it happened (life gained first can hide it; rare).
      const lostNothing = stats.lifeLost === 0 && stats.finalLife >= LIMITED_STARTING_LIFE;
      return { current: stats.lifeLost, target, state: lostNothing ? "met" : "lost" };
    }
  }
}

function counted(current: number, target: number): ObjectiveProgress {
  return { current: Math.min(current, target), target, state: current >= target ? "met" : "pending" };
}

/** Rarity of the Wildcard a hard objective pays (70% common, 30% uncommon), fixed by the seed text. */
export function objectiveWildcardRarity(seedText: string): WildcardRarity {
  const weights = OBJECTIVE_REWARDS.hard.wildcard as Readonly<Partial<Record<WildcardRarity, number>>>;
  const total = WILDCARD_RARITIES.reduce((t, r) => t + (weights[r] ?? 0), 0);
  let roll = nextFloat(hashSeed(seedText)).value * total;
  for (const rarity of WILDCARD_RARITIES) {
    roll -= weights[rarity] ?? 0;
    if (roll < 0) return rarity;
  }
  return "common";
}

/**
 * Settles the objectives of a finished match. They pay only on a win and only
 * when the stats are known (an abandoned match has none). `seedText` makes the
 * Wildcard rarity repeatable.
 */
export function settleObjectives(input: {
  objectives: readonly ObjectiveId[];
  result: MatchResult;
  stats: MatchStats | null;
  seedText: string;
}): ObjectiveOutcome[] {
  return input.objectives.map((id) => {
    const met = input.result === "win" && input.stats !== null && objectiveProgress(id, input.stats).state === "met";
    return { id, met, reward: met ? rewardOf(id, input.seedText) : null };
  });
}

function rewardOf(id: ObjectiveId, seedText: string): ObjectiveReward {
  const level = OBJECTIVES[id].level;
  if (level === "hard") return { wildcard: objectiveWildcardRarity(`${seedText}:${id}`) };
  return { gold: OBJECTIVE_REWARDS[level].gold };
}

/** Gold of the met objectives, before the difficulty multiplier. */
export function objectiveGold(outcomes: readonly ObjectiveOutcome[]): number {
  return outcomes.reduce((sum, o) => sum + (o.reward && "gold" in o.reward ? o.reward.gold : 0), 0);
}

/** Wildcards won by the met objectives, by rarity. */
export function objectiveWildcards(outcomes: readonly ObjectiveOutcome[]): WildcardRarity[] {
  return outcomes.flatMap((o) => (o.reward && "wildcard" in o.reward ? [o.reward.wildcard] : []));
}
