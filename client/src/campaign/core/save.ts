import {
  BASIC_LAND_NAMES,
  DECK_FORMAT_RULES,
  MAX_DECKS_PER_SAVE,
  MAX_SAVE_NAME_LENGTH,
  SAVE_SCHEMA_VERSION,
  STARTING_GOLD,
} from "../config/campaignConfig";
import type { CampaignDeck } from "./deck";
import { createRng } from "./rng";
import { CampaignImportError, type CampaignSave } from "./types";

export interface NewCampaignInput {
  id: string;
  name: string;
  /** ISO timestamp, supplied by the caller. */
  now: string;
  seed: number;
}

/** Trims and bounds a player-typed campaign name; empty input yields `null`. */
export function normalizeCampaignName(raw: string): string | null {
  const name = raw.trim().replace(/\s+/g, " ").slice(0, MAX_SAVE_NAME_LENGTH);
  return name.length > 0 ? name : null;
}

export function createCampaignSave({ id, name, now, seed }: NewCampaignInput): CampaignSave {
  return {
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
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonNegativeInt(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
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
  if (!Array.isArray(value.decks) || value.decks.length > MAX_DECKS_PER_SAVE) return fail("decks");
  const deckIds = new Set<string>();
  for (const deck of value.decks) {
    if (!isValidDeck(deck) || deckIds.has(deck.id)) return fail("deck");
    deckIds.add(deck.id);
  }
}
