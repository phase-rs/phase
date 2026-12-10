import type { SelectableAiDifficulty } from "../../constants/ai";

/**
 * Single source of truth for every tunable number of the Campaign mode.
 * Nothing under `campaign/` may hard-code a balance value; read it from here.
 */

/** Current save-file schema. Bump together with a new entry in `core/migrations.ts`. */
export const SAVE_SCHEMA_VERSION = 4;

/** Marker written into exported files so imports can reject unrelated JSON. */
export const EXPORT_FORMAT = "phase-campaign-save";

/** Highest save length accepted at creation or import (UI guard, not a rule). */
export const MAX_SAVE_NAME_LENGTH = 40;

/** Starting gold of a brand-new campaign. */
export const STARTING_GOLD = 0;

/** Share of opened boosters that also carry one Wildcard (reference spec, section 7). */
export const WILDCARD_BOOSTER_CHANCE = 0.15;

/** Rarity of a Wildcard found in a booster: 50% common, 25% uncommon, 15% rare, 10% mythic. */
export const WILDCARD_BOOSTER_RARITY_WEIGHTS = {
  common: 50,
  uncommon: 25,
  rare: 15,
  mythic: 10,
} as const;

/** Gold multiplier per AI difficulty (engine levels; cEDH is table-wide and excluded). */
export const DIFFICULTY_GOLD_MULTIPLIER: Readonly<Record<SelectableAiDifficulty, number>> = {
  VeryEasy: 0.8,
  Easy: 0.9,
  Medium: 1.0,
  Hard: 1.1,
  VeryHard: 1.2,
};

/** Most copies of one card (by name, main deck + sideboard together) unless listed below. */
export const COPY_LIMIT_DEFAULT = 4;

/**
 * Cards with their own copy limit, by exact name (reference spec, section 8).
 * `Infinity` = any number of copies.
 */
export const COPY_LIMIT_EXCEPTIONS: Readonly<Record<string, number>> = {
  "Relentless Rats": Infinity,
  "Shadowborn Apostle": Infinity,
  "Rat Colony": Infinity,
  "Persistent Petitioners": Infinity,
  "Dragon's Approach": Infinity,
  "Seven Dwarves": 7,
};

/** Largest sideboard a campaign deck may have. */
export const SIDEBOARD_MAX_SIZE = 15;

/**
 * Deck rules per format. Only Limited exists so far (reference spec, section 8):
 * exactly 40 cards, basic lands included, all from one edition.
 */
export const DECK_FORMAT_RULES = {
  limited: { deckSize: 40, sameEdition: true },
} as const;

/** Format a deck gets when none is chosen. */
export const DEFAULT_DECK_FORMAT = "limited" as const;

/** Lands "Suggest lands" aims for, by deck size; other sizes use {@link LAND_RATIO_OTHER_SIZES}. */
export const LAND_COUNT_BY_DECK_SIZE: Readonly<Record<number, number>> = { 40: 17, 60: 24 };
export const LAND_RATIO_OTHER_SIZES = 0.4;

/**
 * Basic lands are free and unlimited in campaign decks (they are never part
 * of the collection). Reference spec, sections 6 and 8.
 */
export const BASIC_LAND_NAMES = ["Plains", "Island", "Swamp", "Mountain", "Forest"] as const;

/** Most decks one campaign may keep (UI/storage guard, not a rule). */
export const MAX_DECKS_PER_SAVE = 30;

/** Longest accepted deck name. */
export const MAX_DECK_NAME_LENGTH = 40;
