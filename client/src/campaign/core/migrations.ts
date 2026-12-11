import { SAVE_SCHEMA_VERSION } from "../config/campaignConfig";
import { CampaignImportError } from "./types";

/** Upgrades a raw save from version N to N + 1. Must not mutate its input. */
export type SaveMigration = (save: Record<string, unknown>) => Record<string, unknown>;

/**
 * `MIGRATIONS[n]` upgrades schema `n` to `n + 1`. Add one entry whenever
 * `SAVE_SCHEMA_VERSION` is bumped; a gap is caught by the tests.
 */
export const MIGRATIONS: Readonly<Record<number, SaveMigration>> = {
  // v1 -> v2: campaigns start owning cards (Phase 2: boosters and inventory).
  1: (save) => ({ ...save, inventory: {} }),
  // v2 -> v3: campaign decks (Phase 3).
  2: (save) => ({ ...save, decks: [] }),
  // v3 -> v4: decks carry a format (Limited was the only one so far).
  3: (save) => ({
    ...save,
    decks: Array.isArray(save.decks) ? save.decks.map((deck) => ({ ...(deck as object), format: "limited" })) : save.decks,
  }),
  // v4 -> v5: wallet, sealed boosters, shop and counters (Phase 4). Boosters can no
  // longer be opened for free, so older saves keep their cards and start with no gold.
  4: (save) => ({
    ...save,
    wildcards: { common: 0, uncommon: 0, rare: 0, mythic: 0 },
    sealedBoosters: [],
    shop: { day: "", purchased: [] },
    counters: { boostersCreated: 0, boostersOpened: 0, recycles: 0 },
    godPackPity: 0,
    claimedEditions: [],
  }),
  // v5 -> v6: quick match state, match in progress and history (Phase 5).
  5: (save) => ({
    ...save,
    quick: { lastDifficulty: "Medium", enemiesDrawn: 0, lastFirstWinDay: "" },
    activeMatch: null,
    history: [],
  }),
  // v6 -> v7: objectives, spoils and the match counter (Phase 6). Older matches get no
  // objectives, so an unfinished one is settled without them.
  6: (save) => {
    const quick = (save.quick ?? {}) as Record<string, unknown>;
    const history = Array.isArray(save.history) ? save.history : [];
    const activeMatch = save.activeMatch as Record<string, unknown> | null | undefined;
    return {
      ...save,
      quick: { ...quick, matchesStarted: history.length },
      pendingSpoils: [],
      activeMatch: activeMatch ? { ...activeMatch, objectives: [] } : (activeMatch ?? null),
      history: history.map((record) => {
        const entry = record as Record<string, unknown>;
        const gold = (entry.gold ?? {}) as Record<string, unknown>;
        return { ...entry, gold: { ...gold, objectives: 0 }, objectives: [], spoilsOffered: false };
      }),
    };
  },
  // v7 -> v8: tournaments (Phase 7): none entered yet; a match in progress is a quick match.
  7: (save) => {
    const counters = (save.counters ?? {}) as Record<string, unknown>;
    const activeMatch = save.activeMatch as Record<string, unknown> | null | undefined;
    return {
      ...save,
      counters: { ...counters, tournaments: 0 },
      tournament: null,
      tournamentDays: { bronze: "", silver: "", gold: "", weekly: "" },
      activeMatch: activeMatch ? { ...activeMatch, tournament: null } : (activeMatch ?? null),
    };
  },
  8: (save) => {
    const activeMatch = save.activeMatch as Record<string, unknown> | null | undefined;
    return {
      ...save,
      missions: { day: "", week: "", daily: [], weekly: [] },
      activeMatch: activeMatch ? { ...activeMatch, deckColors: 0 } : (activeMatch ?? null),
    };
  },
};

/**
 * Brings a raw save up to `target`, applying each step in order. Saves from a
 * newer app version are refused instead of being silently downgraded.
 */
export function migrateSave(
  raw: unknown,
  migrations: Readonly<Record<number, SaveMigration>> = MIGRATIONS,
  target: number = SAVE_SCHEMA_VERSION,
): Record<string, unknown> {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    throw new CampaignImportError("invalid-save", "Invalid campaign save: not an object");
  }
  let current = raw as Record<string, unknown>;
  const version = current.schemaVersion;
  if (typeof version !== "number" || !Number.isInteger(version) || version < 1) {
    throw new CampaignImportError("invalid-save", "Invalid campaign save: missing schemaVersion");
  }
  if (version > target) {
    throw new CampaignImportError(
      "newer-version",
      `Save version ${version} is newer than this app supports (${target})`,
    );
  }
  for (let from = version; from < target; from += 1) {
    const step = migrations[from];
    if (!step) {
      throw new CampaignImportError("invalid-save", `No migration from save version ${from}`);
    }
    current = { ...step(current), schemaVersion: from + 1 };
  }
  return current;
}
