import type { SelectableAiDifficulty } from "../../constants/ai";

/**
 * Single source of truth for every tunable number of the Campaign mode.
 * Nothing under `campaign/` may hard-code a balance value; read it from here.
 */

/** Current save-file schema. Bump together with a new entry in `core/migrations.ts`. */
export const SAVE_SCHEMA_VERSION = 3;

/** Marker written into exported files so imports can reject unrelated JSON. */
export const EXPORT_FORMAT = "phase-campaign-save";

/** Highest save length accepted at creation or import (UI guard, not a rule). */
export const MAX_SAVE_NAME_LENGTH = 40;

/** Starting gold of a brand-new campaign. */
export const STARTING_GOLD = 0;

/**
 * Relative weight of each rarity when a Wildcard picks its card:
 * common 4, uncommon 3, rare 2, mythic 1.
 */
export const WILDCARD_RARITY_WEIGHTS = {
  common: 4,
  uncommon: 3,
  rare: 2,
  mythic: 1,
} as const;

/** Gold multiplier per AI difficulty (engine levels; cEDH is table-wide and excluded). */
export const DIFFICULTY_GOLD_MULTIPLIER: Readonly<Record<SelectableAiDifficulty, number>> = {
  VeryEasy: 0.8,
  Easy: 0.9,
  Medium: 1.0,
  Hard: 1.1,
  VeryHard: 1.2,
};

/** Most copies of one card (by name, main deck + sideboard together) a deck may hold. */
export const DECK_COPY_LIMIT = 4;

/** Largest sideboard a campaign deck may have. */
export const SIDEBOARD_MAX_SIZE = 15;

/**
 * Smallest main deck allowed to start a match. ASSUMPTION (not in the owner's
 * spec yet): the usual Limited minimum of 40 cards.
 */
export const DECK_MIN_SIZE = 40;

/**
 * Lands "Suggest lands" aims for in a main deck, counting non-basic lands
 * already in it. ASSUMPTION: the usual Limited split of 17 lands in 40.
 */
export const SUGGESTED_LAND_COUNT = 17;

/**
 * Basic lands are free and unlimited in campaign decks (they are never part
 * of the collection). ASSUMPTION pending the owner's spec.
 */
export const BASIC_LAND_NAMES = ["Plains", "Island", "Swamp", "Mountain", "Forest"] as const;

/** Most decks one campaign may keep (UI/storage guard, not a rule). */
export const MAX_DECKS_PER_SAVE = 30;

/** Longest accepted deck name. */
export const MAX_DECK_NAME_LENGTH = 40;
