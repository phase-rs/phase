import {
  TOURNAMENTS,
  TOURNAMENT_NAMES,
  TOURNAMENT_ROUNDS,
  TOURNAMENT_SIZE,
  TOURNAMENT_WEEKLY_FORMATS,
  type TournamentTier,
} from "../config/campaignConfig";
import type { DeckFormat } from "./deck";
import { chance, hashSeed, shuffle } from "./rng";
import type { Tournament, TournamentPlacement, TournamentPrize, TournamentRound } from "./types";

const DAY_MS = 86_400_000;
const WEEK_MS = 7 * DAY_MS;
/** A Monday (1970-01-05), the origin of the week index. */
const EPOCH_MONDAY = Date.UTC(1970, 0, 5);

const pad = (n: number) => String(n).padStart(2, "0");

/** The local calendar day of a date, as `YYYY-MM-DD`. */
function dayText(year: number, month: number, day: number): string {
  const d = new Date(Date.UTC(year, month, day));
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())}`;
}

/** The Monday (`YYYY-MM-DD`) of the local week of `date`; weeks run Monday to Sunday. */
export function weekStart(date: Date): string {
  const sinceMonday = (date.getDay() + 6) % 7;
  return dayText(date.getFullYear(), date.getMonth(), date.getDate() - sinceMonday);
}

/** The Monday (`YYYY-MM-DD`) of the week that contains the local calendar day `day` (`YYYY-MM-DD`). */
export function weekOfDay(day: string): string {
  const [year, month, date] = day.split("-").map(Number);
  return weekStart(new Date(year, month - 1, date));
}

/** Weeks since the epoch Monday for the local week of `date`; consecutive weeks differ by 1. */
export function weekIndex(date: Date): number {
  const sinceMonday = (date.getDay() + 6) % 7;
  const monday = Date.UTC(date.getFullYear(), date.getMonth(), date.getDate() - sinceMonday);
  return Math.round((monday - EPOCH_MONDAY) / WEEK_MS);
}

/** Whole days left until the weekly tournament changes (the next Monday): 1 on a Sunday, 7 on a Monday. */
export function daysUntilNextWeek(date: Date): number {
  return 7 - ((date.getDay() + 6) % 7);
}

/**
 * Format of the weekly tournament for a week index (reference spec, section 14):
 * the weeks come in cycles as long as the format list; each cycle shows every
 * format once, in an order drawn from the cycle number (the same for every
 * save); the first format of a cycle is never the last of the previous one.
 */
export function weeklyFormat(index: number): DeckFormat;
export function weeklyFormat<T extends string>(index: number, formats: readonly T[]): T;
export function weeklyFormat(index: number, formats: readonly string[] = TOURNAMENT_WEEKLY_FORMATS): string {
  if (formats.length === 1) return formats[0];
  const cycle = Math.floor(index / formats.length);
  let previousLast: string | null = null;
  let order: string[] = [];
  for (let c = 0; c <= cycle; c += 1) {
    order = shuffle(hashSeed(`weekly-format:${c}`), formats).value;
    if (previousLast !== null && order[0] === previousLast) [order[0], order[1]] = [order[1], order[0]];
    previousLast = order[order.length - 1];
  }
  return order[index - cycle * formats.length];
}

export type TournamentEntryRefusal = "tournament-active" | "already-entered" | "not-enough-gold" | "match-in-progress";

/** Whether `tier` may be entered on this local day / week (does not look at gold or decks). */
export function tierAvailable(days: Readonly<Record<TournamentTier, string>>, tier: TournamentTier, today: string, thisWeekStart: string): boolean {
  return days[tier] !== (TOURNAMENTS[tier].period === "day" ? today : thisWeekStart);
}

/** The seat's pairs for the next round, from the winners of the previous one. */
function pairUp(seats: readonly number[]): [number, number][] {
  const pairs: [number, number][] = [];
  for (let i = 0; i + 1 < seats.length; i += 2) pairs.push([seats[i], seats[i + 1]]);
  return pairs;
}

/**
 * Builds a new bracket: the player and seven distinct generated names, in an
 * order drawn from `(saveId, number)`, paired in the order they sit.
 */
export function createTournament(input: {
  saveId: string;
  tier: TournamentTier;
  number: number;
  startedAt: string;
  deckId: string;
  deckName: string;
  /** Format of the player's deck; the rivals are built for it. */
  format: DeckFormat;
  prizeEdition: string;
}): Tournament {
  const seed = hashSeed(`${input.saveId}:tournament:${input.number}`);
  const names = shuffle(seed, TOURNAMENT_NAMES).value.slice(0, TOURNAMENT_SIZE - 1);
  const seats = shuffle(hashSeed(`${input.saveId}:tournament:${input.number}:seats`), [null, ...names]).value;
  return {
    id: `${input.tier}-${input.number}`,
    tier: input.tier,
    format: input.format,
    number: input.number,
    startedAt: input.startedAt,
    deckId: input.deckId,
    deckName: input.deckName,
    prizeEdition: input.prizeEdition,
    seats,
    playerSeat: seats.indexOf(null),
    rounds: [{ pairs: pairUp(seats.map((_, i) => i)), winners: [] }],
    status: "playing",
    placement: null,
    prize: null,
  };
}

/** Index of the round the player must play next; `null` once the tournament is finished. */
export function pendingRoundIndex(tournament: Tournament): number | null {
  return tournament.status === "playing" ? tournament.rounds.length - 1 : null;
}

/** The player's opponent in the pending round (a seat number); `null` when finished. */
export function playerOpponentSeat(tournament: Tournament): number | null {
  const index = pendingRoundIndex(tournament);
  if (index === null) return null;
  const pair = tournament.rounds[index].pairs.find((p) => p.includes(tournament.playerSeat));
  return pair ? (pair[0] === tournament.playerSeat ? pair[1] : pair[0]) : null;
}

/** 50/50 result of a table the player is not in, fixed by the save, the tournament, the round and the table. */
function simulateTable(saveId: string, tournament: Tournament, round: number, table: number, pair: readonly [number, number]): number {
  const first = chance(hashSeed(`${saveId}:tournament:${tournament.number}:r${round}:t${table}`), 0.5).value;
  return first ? pair[0] : pair[1];
}

function winnersOf(saveId: string, tournament: Tournament, round: number, pairs: readonly [number, number][], playerWon: boolean | null): number[] {
  return pairs.map((pair, table) => {
    if (playerWon !== null && pair.includes(tournament.playerSeat)) {
      return playerWon ? tournament.playerSeat : pair[0] === tournament.playerSeat ? pair[1] : pair[0];
    }
    return simulateTable(saveId, tournament, round, table, pair);
  });
}

const PLACEMENT_BY_ROUND: readonly TournamentPlacement[] = ["quarter", "semi", "final"];

/**
 * Applies the result of the player's match of the pending round: the other
 * tables are simulated; a win goes on to the next round (or wins the
 * tournament after the final); a loss ends it, and the rest of the bracket is
 * simulated so there is a champion. Finishing does not pay: see {@link tournamentPrize}.
 */
export function resolveRound(saveId: string, tournament: Tournament, playerWon: boolean): Tournament {
  const index = pendingRoundIndex(tournament);
  if (index === null) return tournament;
  const rounds: TournamentRound[] = tournament.rounds.slice(0, index);
  const current = tournament.rounds[index];
  let winners = winnersOf(saveId, tournament, index, current.pairs, playerWon);
  rounds.push({ pairs: current.pairs, winners });

  if (playerWon && index < TOURNAMENT_ROUNDS - 1) {
    return { ...tournament, rounds: [...rounds, { pairs: pairUp(winners), winners: [] }] };
  }
  // The player is out, or just won the final: play out the bracket for the record.
  for (let round = index + 1; round < TOURNAMENT_ROUNDS; round += 1) {
    const pairs = pairUp(winners);
    winners = winnersOf(saveId, tournament, round, pairs, null);
    rounds.push({ pairs, winners });
  }
  return {
    ...tournament,
    rounds,
    status: "finished",
    placement: playerWon ? "champion" : PLACEMENT_BY_ROUND[index],
  };
}

/** Name of the champion of a finished tournament (`null` is the player). */
export function tournamentChampion(tournament: Tournament): string | null {
  const final = tournament.rounds[TOURNAMENT_ROUNDS - 1];
  if (tournament.status !== "finished" || !final || final.winners.length === 0) return null;
  return tournament.seats[final.winners[0]];
}

/** Gold and boosters for a placement (reference spec, section 14); a first-round loss pays nothing. */
export function tournamentPrize(tier: TournamentTier, placement: TournamentPlacement): TournamentPrize {
  const { prizes, boosters } = TOURNAMENTS[tier];
  switch (placement) {
    case "champion":
      return { gold: prizes.champion, boosters: boosters.champion };
    case "final":
      return { gold: prizes.final, boosters: boosters.final };
    case "semi":
      return { gold: prizes.semi, boosters: 0 };
    case "quarter":
      return { gold: 0, boosters: 0 };
  }
}
