import type { SelectableAiDifficulty } from "../../constants/ai";
import { DEFAULT_DECK_FORMAT, DIFFICULTY_GOLD_MULTIPLIER, QUICK_MATCH } from "../config/campaignConfig";
import type { DeckFormat } from "./deck";
import type { EnemyDeck } from "./enemyDeck";
import { recordMissionEvent } from "./missions";
import { drawObjectives, objectiveGold, objectiveWildcards, settleObjectives } from "./objectives";
import { hashSeed } from "./rng";
import { spoilOffer } from "./spoils";
import { resolveRound, tournamentPrize } from "./tournament";
import { grantBoosters } from "./sealed";
import type { ActiveMatch, CampaignSave, GoldBreakdown, MatchRecord, MatchResult, MatchStats, PendingSpoil } from "./types";

/** Gold multiplier of a difficulty, never below {@link QUICK_MATCH.minMultiplier}. */
export function difficultyMultiplier(difficulty: SelectableAiDifficulty): number {
  return Math.max(DIFFICULTY_GOLD_MULTIPLIER[difficulty], QUICK_MATCH.minMultiplier);
}

/**
 * Gold of a settled quick match (reference spec, sections 5 and 11): win or
 * loss gold, plus the first win of the local day and the gold of the met
 * objectives, all multiplied by the difficulty factor and rounded to a whole number.
 */
export function computeMatchGold(input: {
  result: MatchResult;
  difficulty: SelectableAiDifficulty;
  /** Whether no first-win bonus was paid yet today. Ignored for a loss. */
  firstWinOfDay: boolean;
  /** Gold of the objectives met, before the multiplier. Defaults to none. */
  objectiveGold?: number;
}): GoldBreakdown {
  const won = input.result === "win";
  const base = won ? QUICK_MATCH.winGold : QUICK_MATCH.lossGold;
  const firstWin = won && input.firstWinOfDay ? QUICK_MATCH.firstWinOfDayGold : 0;
  const objectives = input.objectiveGold ?? 0;
  const multiplier = difficultyMultiplier(input.difficulty);
  return { base, firstWin, objectives, multiplier, total: Math.round((base + firstWin + objectives) * multiplier) };
}

/**
 * Seed of the next enemy: `saveId + format + enemy counter` (reference spec,
 * section 11). Advances the counter, so "draw another" gives a different enemy
 * and the same save always replays the same sequence.
 */
export function drawEnemySeed(save: CampaignSave): { seed: number; save: CampaignSave } {
  const seed = hashSeed(`${save.id}:limited:${save.quick.enemiesDrawn}`);
  return { seed, save: { ...save, quick: { ...save.quick, enemiesDrawn: save.quick.enemiesDrawn + 1 } } };
}

export interface StartQuickMatchInput {
  /** Game id. */
  id: string;
  /** ISO timestamp supplied by the caller. */
  startedAt: string;
  difficulty: SelectableAiDifficulty;
  deckId: string;
  deckName: string;
  /** Colors in the deck (see `deckColorCount`); 0 when unknown. */
  deckColors: number;
  enemy: EnemyDeck;
}

/**
 * Writes the match in progress (and the chosen difficulty) into the save. Call
 * it and persist the result BEFORE the game starts (reference spec, section 15).
 */
export function startQuickMatch(save: CampaignSave, input: StartQuickMatchInput): CampaignSave {
  const objectives = drawObjectives(hashSeed(`${save.id}:objectives:${save.quick.matchesStarted}`));
  const activeMatch: ActiveMatch = { ...input, objectives, tournament: null };
  return {
    ...save,
    activeMatch,
    quick: { ...save.quick, lastDifficulty: input.difficulty, matchesStarted: save.quick.matchesStarted + 1 },
  };
}

export interface FinishQuickMatchInput {
  /** Must equal the id of the match in progress. */
  matchId: string;
  result: MatchResult;
  /** ISO timestamp supplied by the caller. */
  endedAt: string;
  /** Local calendar day (`YYYY-MM-DD`) of `endedAt`, supplied by the caller. */
  day: string;
  /** Left, closed the app or timed out; always a loss. */
  abandoned: boolean;
  stats: MatchStats | null;
}

export interface FinishQuickMatchOutput {
  save: CampaignSave;
  /** What was settled; `null` when nothing was (no match in progress, or another game id). */
  record: MatchRecord | null;
}

/**
 * Settles the match in progress: pays gold and the objectives, queues the spoil
 * offer of a win, stores the history record and clears the match. Keyed by game id, so settling the same game twice (or a
 * game that is not the one in progress) returns the save untouched.
 */
export function finishQuickMatch(save: CampaignSave, input: FinishQuickMatchInput): FinishQuickMatchOutput {
  const match = save.activeMatch;
  if (!match || match.id !== input.matchId) return { save, record: null };

  const result: MatchResult = input.abandoned ? "loss" : input.result;
  if (match.tournament) return finishTournamentMatch(save, match, result, input);
  const objectives = settleObjectives({
    objectives: match.objectives,
    result,
    stats: input.stats,
    seedText: `${save.id}:${match.id}`,
  });
  const gold = computeMatchGold({
    result,
    difficulty: match.difficulty,
    firstWinOfDay: save.quick.lastFirstWinDay !== input.day,
    objectiveGold: objectiveGold(objectives),
  });
  const offer = result === "win" ? spoilOffer(match.enemy, hashSeed(`${save.id}:${match.id}:spoils`)) : [];
  const pendingSpoils: PendingSpoil[] = offer.length > 0 ? [...save.pendingSpoils, { matchId: match.id, options: offer }] : save.pendingSpoils;
  const wildcards = { ...save.wildcards };
  for (const rarity of objectiveWildcards(objectives)) wildcards[rarity] += 1;
  const record: MatchRecord = {
    id: match.id,
    endedAt: input.endedAt,
    result,
    abandoned: input.abandoned,
    deckId: match.deckId,
    deckName: match.deckName,
    format: formatOfMatch(save, match),
    enemySet: match.enemy.setCode,
    enemyColors: match.enemy.colors,
    difficulty: match.difficulty,
    tournament: false,
    gold,
    stats: input.stats,
    objectives,
    spoilsOffered: offer.length > 0,
  };
  // Only a match played to the end and won counts for missions (reference spec, section 13).
  const counted = result === "win" && !input.abandoned
    ? recordMissionEvent(save, { type: "win", difficulty: match.difficulty, deckColors: match.deckColors }, input.day)
    : save;
  return {
    save: {
      ...counted,
      gold: save.gold + gold.total,
      wildcards,
      pendingSpoils,
      activeMatch: null,
      quick: { ...save.quick, lastFirstWinDay: gold.firstWin > 0 ? input.day : save.quick.lastFirstWinDay },
      history: [record, ...save.history].slice(0, QUICK_MATCH.historyLimit),
    },
    record,
  };
}

/** Format of a match's deck; Limited when that deck was deleted since. */
function formatOfMatch(save: CampaignSave, match: ActiveMatch): DeckFormat {
  return save.decks.find((deck) => deck.id === match.deckId)?.format ?? DEFAULT_DECK_FORMAT;
}

/**
 * A tournament match pays no gold of its own (the prize is the payment), has no
 * objectives or spoils and does not count as a quick match. Its result moves the
 * bracket on; a loss (or leaving) ends the player's run and pays the placement.
 */
function finishTournamentMatch(
  save: CampaignSave,
  match: ActiveMatch,
  result: MatchResult,
  input: FinishQuickMatchInput,
): FinishQuickMatchOutput {
  const record: MatchRecord = {
    id: match.id,
    endedAt: input.endedAt,
    result,
    abandoned: input.abandoned,
    deckId: match.deckId,
    deckName: match.deckName,
    format: formatOfMatch(save, match),
    enemySet: match.enemy.setCode,
    enemyColors: match.enemy.colors,
    difficulty: match.difficulty,
    tournament: true,
    gold: { base: 0, firstWin: 0, objectives: 0, multiplier: 1, total: 0 },
    stats: input.stats,
    objectives: [],
    spoilsOffered: false,
  };
  const before = save.tournament;
  const base: CampaignSave = { ...save, activeMatch: null, history: [record, ...save.history].slice(0, QUICK_MATCH.historyLimit) };
  if (!before || before.id !== match.tournament?.id || before.status !== "playing") return { save: base, record };

  const after = resolveRound(save.id, before, result === "win");
  if (after.status !== "finished" || !after.placement) return { save: { ...base, tournament: after }, record };
  const prize = tournamentPrize(after.tier, after.placement);
  const paid = grantBoosters(
    { ...base, gold: base.gold + prize.gold, tournament: { ...after, prize } },
    Array<string>(prize.boosters).fill(after.prizeEdition),
  );
  // A tournament that ended counts for the tournament missions, and only for those.
  return { save: recordMissionEvent(paid, { type: "tournamentFinished", tier: after.tier, placement: after.placement }, input.day), record };
}

/**
 * On reopening the app: a match left unfinished for more than
 * {@link QUICK_MATCH.resumeWaitHours} hours counts as an abandoned loss
 * (reference spec, section 15). Returns the same save when there is nothing to do.
 */
export function expireStaleMatch(save: CampaignSave, now: string, day: string): CampaignSave {
  const match = save.activeMatch;
  if (!match) return save;
  const waitedMs = Date.parse(now) - Date.parse(match.startedAt);
  if (!(waitedMs > QUICK_MATCH.resumeWaitHours * 3_600_000)) return save;
  return finishQuickMatch(save, {
    matchId: match.id,
    result: "loss",
    endedAt: now,
    day,
    abandoned: true,
    stats: null,
  }).save;
}
