import type { CampaignDeck } from "./deck";
import type { Inventory } from "./inventory";
import type { RngState } from "./rng";

/**
 * Persisted shape of one campaign. Everything here is plain JSON so it can be
 * stored in IndexedDB and exported to a file unchanged. Timestamps are ISO
 * strings supplied by the caller — `core/` never reads the clock.
 */
export interface CampaignSave {
  schemaVersion: number;
  id: string;
  name: string;
  createdAt: string;
  updatedAt: string;
  /** Seed the campaign was created with (kept for reproducibility and bug reports). */
  seed: number;
  /** Current position in the random sequence; advances as boosters are opened. */
  rngState: RngState;
  gold: number;
  /** Cards owned: card key (`SET:number`, `:foil` suffix for foils) → copies. */
  inventory: Inventory;
  /** Decks built from the inventory; kept apart from the app-wide "My Decks". */
  decks: CampaignDeck[];
}

/** Lightweight row for the campaign list; avoids loading whole saves to render it. */
export type CampaignSummary = Pick<CampaignSave, "id" | "name" | "createdAt" | "updatedAt" | "gold">;

/** File envelope produced by "Export" and consumed by "Import". */
export interface CampaignExportFile {
  format: string;
  exportedAt: string;
  save: unknown;
}

export type ImportErrorCode =
  | "invalid-json"
  | "not-a-campaign-file"
  | "invalid-save"
  | "newer-version";

export class CampaignImportError extends Error {
  constructor(readonly code: ImportErrorCode, message: string) {
    super(message);
    this.name = "CampaignImportError";
  }
}
