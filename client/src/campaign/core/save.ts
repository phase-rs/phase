import {
  BASIC_LAND_NAMES,
  DECK_FORMAT_RULES,
  DIFFICULTY_GOLD_MULTIPLIER,
  MAX_DECKS_PER_SAVE,
  MAX_SAVE_NAME_LENGTH,
  MISSIONS,
  MISSION_SLOTS,
  OBJECTIVES,
  TOURNAMENTS,
  TOURNAMENT_ROUNDS,
  TOURNAMENT_SIZE,
  TOURNAMENT_TIERS,
  QUICK_MATCH,
  WILDCARD_RARITIES,
  SAVE_SCHEMA_VERSION,
  STARTER_KIT,
  STARTING_GOLD,
} from "../config/campaignConfig";
import type { CampaignDeck } from "./deck";
import { createRng } from "./rng";
import { grantBoosters } from "./sealed";
import { CampaignImportError, type CampaignSave } from "./types";

export interface NewCampaignInput {
  id: string;
  name: string;
  /** Edition the starter kit is opened from. */
  startEdition: string;
  /** ISO timestamp, supplied by the caller. */
  now: string;
  seed: number;
}

/** Trims and bounds a player-typed campaign name; empty input yields `null`. */
export function normalizeCampaignName(raw: string): string | null {
  const name = raw.trim().replace(/\s+/g, " ").slice(0, MAX_SAVE_NAME_LENGTH);
  return name.length > 0 ? name : null;
}

export function createCampaignSave({ id, name, startEdition, now, seed }: NewCampaignInput): CampaignSave {
  const empty: CampaignSave = {
    schemaVersion: SAVE_SCHEMA_VERSION,
    id,
    name,
    createdAt: now,
    updatedAt: now,
    seed: createRng(seed),
    rngState: createRng(seed),
    gold: STARTING_GOLD,
    inventory: {},
    decks: [],
    wildcards: { ...STARTER_KIT.wildcards },
    sealedBoosters: [],
    shop: { day: "", purchased: [] },
    counters: { boostersCreated: 0, boostersOpened: 0, recycles: 0, tournaments: 0 },
    godPackPity: 0,
    claimedEditions: [],
    quick: { lastDifficulty: QUICK_MATCH.defaultDifficulty, enemiesDrawn: 0, lastFirstWinDay: "", matchesStarted: 0 },
    activeMatch: null,
    history: [],
    pendingSpoils: [],
    tournament: null,
    tournamentDays: { bronze: "", silver: "", gold: "", weekly: "" },
    missions: { day: "", week: "", daily: [], weekly: [] },
  };
  // Starter kit: normal boosters of the chosen edition (never a god pack) and some Wildcards.
  return grantBoosters(empty, Array<string>(STARTER_KIT.boosters).fill(startEdition.toUpperCase()), { kit: true });
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonNegativeInt(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

function isWallet(value: unknown): boolean {
  return isRecord(value) && WILDCARD_RARITIES.every((rarity) => isNonNegativeInt(value[rarity]));
}

function isSealedBooster(value: unknown): boolean {
  return (
    isRecord(value) &&
    typeof value.id === "string" &&
    value.id.length > 0 &&
    typeof value.setCode === "string" &&
    value.setCode.length > 0 &&
    isNonNegativeInt(value.seed) &&
    value.seed <= 0xffffffff
  );
}

function isCountMap(value: unknown): boolean {
  return (
    isRecord(value) &&
    Object.entries(value).every(([key, count]) => key.length > 0 && !key.endsWith(":foil") && isNonNegativeInt(count) && count > 0)
  );
}

function isValidDeck(value: unknown): value is CampaignDeck {
  if (!isRecord(value)) return false;
  const { id, name, format, main, side, basics } = value;
  return (
    typeof id === "string" &&
    id.length > 0 &&
    typeof name === "string" &&
    name.trim().length > 0 &&
    typeof format === "string" &&
    format in DECK_FORMAT_RULES &&
    isCountMap(main) &&
    isCountMap(side) &&
    isRecord(basics) &&
    BASIC_LAND_NAMES.every((land) => isNonNegativeInt(basics[land]))
  );
}

function isMatchEnd(value: unknown): boolean {
  return (
    isRecord(value) &&
    typeof value.id === "string" &&
    value.id.length > 0 &&
    typeof value.deckId === "string" &&
    typeof value.deckName === "string" &&
    typeof value.difficulty === "string" &&
    value.difficulty in DIFFICULTY_GOLD_MULTIPLIER
  );
}

const isObjectiveId = (value: unknown): boolean => typeof value === "string" && value in OBJECTIVES;

function isActiveMatch(value: unknown): boolean {
  return (
    isMatchEnd(value) &&
    isRecord(value) &&
    Array.isArray(value.objectives) &&
    value.objectives.every(isObjectiveId) &&
    isNonNegativeInt(value.deckColors) &&
    typeof value.startedAt === "string" &&
    !Number.isNaN(Date.parse(value.startedAt)) &&
    isRecord(value.enemy) &&
    typeof value.enemy.setCode === "string" &&
    Array.isArray(value.enemy.cards) &&
    Array.isArray(value.enemy.colors) &&
    isRecord(value.enemy.basics) &&
    (value.tournament === null ||
      (isRecord(value.tournament) && typeof value.tournament.id === "string" && isNonNegativeInt(value.tournament.round)))
  );
}

function isMatchRecord(value: unknown): boolean {
  return (
    isMatchEnd(value) &&
    isRecord(value) &&
    typeof value.endedAt === "string" &&
    (value.result === "win" || value.result === "loss") &&
    typeof value.abandoned === "boolean" &&
    isRecord(value.gold) &&
    isNonNegativeInt(value.gold.total) &&
    isNonNegativeInt(value.gold.objectives) &&
    Array.isArray(value.objectives) &&
    value.objectives.every((o) => isRecord(o) && isObjectiveId(o.id) && typeof o.met === "boolean") &&
    typeof value.spoilsOffered === "boolean"
  );
}

const isSeat = (value: unknown): boolean => isNonNegativeInt(value) && value < TOURNAMENT_SIZE;

function isTournamentRound(value: unknown): boolean {
  return (
    isRecord(value) &&
    Array.isArray(value.pairs) &&
    value.pairs.every((pair) => Array.isArray(pair) && pair.length === 2 && pair.every(isSeat)) &&
    Array.isArray(value.winners) &&
    value.winners.every(isSeat) &&
    value.winners.length <= value.pairs.length
  );
}

function isTournament(value: unknown): boolean {
  return (
    isRecord(value) &&
    typeof value.id === "string" &&
    value.id.length > 0 &&
    typeof value.tier === "string" &&
    value.tier in TOURNAMENTS &&
    typeof value.format === "string" &&
    value.format in DECK_FORMAT_RULES &&
    isNonNegativeInt(value.number) &&
    typeof value.startedAt === "string" &&
    typeof value.deckId === "string" &&
    typeof value.deckName === "string" &&
    typeof value.prizeEdition === "string" &&
    Array.isArray(value.seats) &&
    value.seats.length === TOURNAMENT_SIZE &&
    value.seats.every((seat) => seat === null || typeof seat === "string") &&
    isSeat(value.playerSeat) &&
    Array.isArray(value.rounds) &&
    value.rounds.length >= 1 &&
    value.rounds.length <= TOURNAMENT_ROUNDS &&
    value.rounds.every(isTournamentRound) &&
    (value.status === "playing" || value.status === "finished") &&
    (value.placement === null || ["quarter", "semi", "final", "champion"].includes(value.placement as string)) &&
    (value.prize === null || (isRecord(value.prize) && isNonNegativeInt(value.prize.gold) && isNonNegativeInt(value.prize.boosters)))
  );
}

function isMissionEntry(period: "day" | "week") {
  return (value: unknown): boolean =>
    isRecord(value) &&
    typeof value.id === "string" &&
    value.id in MISSIONS &&
    MISSIONS[value.id as keyof typeof MISSIONS].period === period &&
    isNonNegativeInt(value.progress) &&
    value.progress <= MISSIONS[value.id as keyof typeof MISSIONS].target &&
    typeof value.claimed === "boolean";
}

function isMissionBoard(value: unknown): boolean {
  return (
    isRecord(value) &&
    typeof value.day === "string" &&
    typeof value.week === "string" &&
    Array.isArray(value.daily) &&
    value.daily.length <= MISSION_SLOTS.day.length &&
    value.daily.every(isMissionEntry("day")) &&
    Array.isArray(value.weekly) &&
    value.weekly.length <= MISSION_SLOTS.week.length &&
    value.weekly.every(isMissionEntry("week"))
  );
}

function isPendingSpoil(value: unknown): boolean {
  return (
    isRecord(value) &&
    typeof value.matchId === "string" &&
    value.matchId.length > 0 &&
    Array.isArray(value.options) &&
    value.options.length > 0 &&
    value.options.every(
      (card) => isRecord(card) && typeof card.key === "string" && card.key.length > 0 && !card.key.endsWith(":foil") && typeof card.name === "string" && typeof card.rarity === "string",
    )
  );
}

/**
 * Validates a save already at the current schema. Anything that is not a
 * well-formed current save throws, so corrupt files never reach the store.
 */
export function assertValidSave(value: unknown): asserts value is CampaignSave {
  const fail = (why: string): never => {
    throw new CampaignImportError("invalid-save", `Invalid campaign save: ${why}`);
  };
  if (!isRecord(value)) return fail("not an object");
  if (value.schemaVersion !== SAVE_SCHEMA_VERSION) return fail("unexpected schemaVersion");
  if (typeof value.id !== "string" || value.id.length === 0) return fail("id");
  if (typeof value.name !== "string" || normalizeCampaignName(value.name) === null) return fail("name");
  if (typeof value.createdAt !== "string" || Number.isNaN(Date.parse(value.createdAt))) return fail("createdAt");
  if (typeof value.updatedAt !== "string" || Number.isNaN(Date.parse(value.updatedAt))) return fail("updatedAt");
  if (!isNonNegativeInt(value.seed) || value.seed > 0xffffffff) return fail("seed");
  if (!isNonNegativeInt(value.rngState) || value.rngState > 0xffffffff) return fail("rngState");
  if (!isNonNegativeInt(value.gold)) return fail("gold");
  if (!isRecord(value.inventory)) return fail("inventory");
  for (const [key, count] of Object.entries(value.inventory)) {
    if (key.length === 0 || !isNonNegativeInt(count)) return fail(`inventory entry ${key}`);
  }
  if (!isWallet(value.wildcards)) return fail("wildcards");
  if (!Array.isArray(value.sealedBoosters) || !value.sealedBoosters.every(isSealedBooster)) return fail("sealedBoosters");
  if (!isRecord(value.shop) || typeof value.shop.day !== "string" || !Array.isArray(value.shop.purchased) || !value.shop.purchased.every(isNonNegativeInt)) return fail("shop");
  const counters = value.counters;
  if (!isRecord(counters) || !["boostersCreated", "boostersOpened", "recycles", "tournaments"].every((k) => isNonNegativeInt(counters[k]))) return fail("counters");
  if (!isNonNegativeInt(value.godPackPity)) return fail("godPackPity");
  if (!Array.isArray(value.claimedEditions) || !value.claimedEditions.every((e) => typeof e === "string")) return fail("claimedEditions");
  const quick = value.quick;
  if (
    !isRecord(quick) ||
    typeof quick.lastDifficulty !== "string" ||
    !(quick.lastDifficulty in DIFFICULTY_GOLD_MULTIPLIER) ||
    !isNonNegativeInt(quick.enemiesDrawn) ||
    typeof quick.lastFirstWinDay !== "string" ||
    !isNonNegativeInt(quick.matchesStarted)
  ) return fail("quick");
  if (value.tournament !== null && !isTournament(value.tournament)) return fail("tournament");
  const days = value.tournamentDays;
  if (!isRecord(days) || !TOURNAMENT_TIERS.every((tier) => typeof days[tier] === "string")) return fail("tournamentDays");
  if (!isMissionBoard(value.missions)) return fail("missions");
  if (!Array.isArray(value.pendingSpoils) || !value.pendingSpoils.every(isPendingSpoil)) return fail("pendingSpoils");
  if (value.activeMatch !== null && !isActiveMatch(value.activeMatch)) return fail("activeMatch");
  if (!Array.isArray(value.history) || value.history.length > QUICK_MATCH.historyLimit || !value.history.every(isMatchRecord)) return fail("history");
  if (!Array.isArray(value.decks) || value.decks.length > MAX_DECKS_PER_SAVE) return fail("decks");
  const deckIds = new Set<string>();
  for (const deck of value.decks) {
    if (!isValidDeck(deck) || deckIds.has(deck.id)) return fail("deck");
    deckIds.add(deck.id);
  }
}
