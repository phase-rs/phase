import { TOURNAMENTS, type TournamentTier } from "../config/campaignConfig";
import type { DeckFormat } from "./deck";
import type { EnemyDeck } from "./enemyDeck";
import { createTournament, pendingRoundIndex, tierAvailable, type TournamentEntryRefusal } from "./tournament";
import type { ActiveMatch, CampaignSave } from "./types";

export type EnterTournamentResult = { ok: true; save: CampaignSave } | { ok: false; reason: TournamentEntryRefusal };

export interface EnterTournamentInput {
  tier: TournamentTier;
  deckId: string;
  deckName: string;
  /** Format of the deck (a weekly tournament asks for the week's format). */
  deckFormat: DeckFormat;
  /** ISO timestamp supplied by the caller. */
  now: string;
  /** Local calendar day (`YYYY-MM-DD`) and the Monday of the local week, supplied by the caller. */
  day: string;
  weekStart: string;
  /** Edition of the prize boosters, drawn by the caller. */
  prizeEdition: string;
}

/**
 * Signs the player up: takes the fee at once, records the day or week so the
 * tier cannot be entered again until it changes, and builds the bracket
 * (reference spec, section 14). Only one tournament runs at a time; a finished
 * one that was not closed is replaced.
 */
export function enterTournament(save: CampaignSave, input: EnterTournamentInput): EnterTournamentResult {
  const config = TOURNAMENTS[input.tier];
  if (save.tournament?.status === "playing") return { ok: false, reason: "tournament-active" };
  if (save.activeMatch) return { ok: false, reason: "match-in-progress" };
  if (!tierAvailable(save.tournamentDays, input.tier, input.day, input.weekStart)) return { ok: false, reason: "already-entered" };
  if (save.gold < config.fee) return { ok: false, reason: "not-enough-gold" };
  const tournament = createTournament({
    saveId: save.id,
    tier: input.tier,
    number: save.counters.tournaments,
    startedAt: input.now,
    deckId: input.deckId,
    deckName: input.deckName,
    format: input.deckFormat,
    prizeEdition: input.prizeEdition,
  });
  return {
    ok: true,
    save: {
      ...save,
      gold: save.gold - config.fee,
      counters: { ...save.counters, tournaments: save.counters.tournaments + 1 },
      tournamentDays: { ...save.tournamentDays, [input.tier]: config.period === "day" ? input.day : input.weekStart },
      tournament,
      updatedAt: input.now,
    },
  };
}

/**
 * Writes the tournament match in progress (before the game starts). The rival
 * always plays at the tier's AI difficulty; tournament matches have no
 * objectives. `null` when there is no pending round or a match is already running.
 */
export function startTournamentMatch(
  save: CampaignSave,
  input: { id: string; startedAt: string; enemy: EnemyDeck },
): CampaignSave | null {
  const tournament = save.tournament;
  const round = tournament ? pendingRoundIndex(tournament) : null;
  if (!tournament || round === null || save.activeMatch) return null;
  const activeMatch: ActiveMatch = {
    id: input.id,
    startedAt: input.startedAt,
    difficulty: TOURNAMENTS[tournament.tier].difficulty,
    deckId: tournament.deckId,
    deckName: tournament.deckName,
    enemy: input.enemy,
    objectives: [],
    deckColors: 0,
    tournament: { id: tournament.id, round },
  };
  return { ...save, activeMatch };
}

/** Dismisses a finished tournament (its prize was paid when it ended). */
export function closeTournament(save: CampaignSave, now: string): CampaignSave {
  if (save.tournament?.status !== "finished") return save;
  return { ...save, tournament: null, updatedAt: now };
}
