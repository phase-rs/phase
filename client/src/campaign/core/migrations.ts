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
