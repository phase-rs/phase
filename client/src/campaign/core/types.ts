import type { SelectableAiDifficulty } from "../../constants/ai";
import type { CampaignDeck } from "./deck";
import type { EnemyDeck } from "./enemyDeck";
import type { Rarity } from "./limitedPool";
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
  /** Wildcards: one wallet for every edition. */
  wildcards: Wallet;
  /** Bought or won boosters still closed. Each has its own seed, fixed when it is created. */
  sealedBoosters: SealedBooster[];
  /** Daily shop state. Offers are re-derived from the seed and the day, never stored. */
  shop: ShopState;
  counters: Counters;
  /** Boosters opened since the last god pack (kit boosters do not count). */
  godPackPity: number;
  /** Editions already paid for completion. */
  claimedEditions: string[];
  /** Quick match bookkeeping (Phase 5). */
  quick: QuickState;
  /** The match started and not yet settled; `null` when none. Written before the game begins. */
  activeMatch: ActiveMatch | null;
  /** Settled matches, newest first, at most `QUICK_MATCH.historyLimit`. */
  history: MatchRecord[];
}

export interface QuickState {
  /** Last difficulty the player picked. */
  lastDifficulty: SelectableAiDifficulty;
  /** Enemies drawn so far; part of the enemy seed, so "draw another" gives a new one. */
  enemiesDrawn: number;
  /** Local day (`YYYY-MM-DD`) of the last first-win-of-the-day bonus; empty before the first. */
  lastFirstWinDay: string;
}

export type MatchResult = "win" | "loss";

export interface ActiveMatch {
  /** Game id; the key that stops one match from being settled twice. */
  id: string;
  startedAt: string;
  difficulty: SelectableAiDifficulty;
  deckId: string;
  /** Snapshot, so the history still reads right if the deck is renamed or deleted. */
  deckName: string;
  enemy: EnemyDeck;
}

/** Numbers read from the game's events (used by objectives in Phase 6). */
export interface MatchStats {
  turns: number;
  spellsCast: number;
  /** Spells cast with mana value 5 or more. */
  bigSpellsCast: number;
  lifeLost: number;
  finalLife: number;
}

export interface GoldBreakdown {
  /** Win or loss gold before any bonus. */
  base: number;
  /** First win of the local day bonus; 0 when not earned. */
  firstWin: number;
  multiplier: number;
  /** `round((base + firstWin) * multiplier)`. */
  total: number;
}

export interface MatchRecord {
  id: string;
  endedAt: string;
  result: MatchResult;
  /** Left, closed the app or timed out instead of playing to the end. */
  abandoned: boolean;
  deckId: string;
  deckName: string;
  format: "limited";
  enemySet: string;
  enemyColors: readonly string[];
  difficulty: SelectableAiDifficulty;
  /** Reserved for tournament matches (Phase 7). */
  tournament: boolean;
  gold: GoldBreakdown;
  stats: MatchStats | null;
}

export type WildcardRarity = "common" | "uncommon" | "rare" | "mythic";
export type Wallet = Record<WildcardRarity, number>;

export interface SealedBooster {
  id: string;
  setCode: string;
  /** Fixed when the booster is created, so reloading the save never re-rolls it. */
  seed: number;
  /** Part of the starter kit: never a god pack, outside the pity count. */
  kit?: boolean;
}

export interface ShopState {
  /** Local day (`YYYY-MM-DD`) the purchases below belong to; empty before the first visit. */
  day: string;
  /** Indices (into that day's offers) already bought. */
  purchased: number[];
}

export interface Counters {
  boostersCreated: number;
  boostersOpened: number;
  recycles: number;
}

export type { Rarity };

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
