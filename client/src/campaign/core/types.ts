import type { SelectableAiDifficulty } from "../../constants/ai";
import type { MissionId, ObjectiveId, TournamentTier } from "../config/campaignConfig";
import type { CampaignDeck, DeckFormat } from "./deck";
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
  /** Spoil offers won and not yet chosen; each stays until the player picks a card. */
  pendingSpoils: PendingSpoil[];
  /** Tournament in progress, or the last one finished until the player closes it (Phase 7). */
  tournament: Tournament | null;
  /** Last local day (`YYYY-MM-DD`) a daily tier was entered, and the Monday (`YYYY-MM-DD`) of the last weekly entry. */
  tournamentDays: Record<TournamentTier, string>;
  /** Daily and weekly missions with their progress (Phase 8). */
  missions: MissionBoard;
}

/** One drawn mission: progress counts up to the mission's target; the prize is collected by hand. */
export interface MissionEntry {
  id: MissionId;
  progress: number;
  claimed: boolean;
}

/**
 * The boards in play. `day` / `week` (`YYYY-MM-DD` of the day / of the Monday) say which period each
 * board belongs to; when the period passes the board is redrawn and unclaimed prizes are lost.
 * Both are empty before the first board is drawn.
 */
export interface MissionBoard {
  day: string;
  week: string;
  daily: MissionEntry[];
  weekly: MissionEntry[];
}

export type TournamentPlacement = "quarter" | "semi" | "final" | "champion";

/** One round of the bracket: `winners[i]` is the seat that won `pairs[i]`; empty while the round is pending. */
export interface TournamentRound {
  pairs: [number, number][];
  winners: number[];
}

export interface TournamentPrize {
  gold: number;
  /** Closed boosters of {@link Tournament.prizeEdition}. */
  boosters: number;
}

export interface Tournament {
  id: string;
  tier: TournamentTier;
  format: DeckFormat;
  /** Counts the tournaments entered; part of every seed. */
  number: number;
  startedAt: string;
  deckId: string;
  deckName: string;
  /** Edition the prize boosters come from, drawn at sign-up. */
  prizeEdition: string;
  /** Names by seat (the bracket order); `null` is the player. */
  seats: (string | null)[];
  playerSeat: number;
  rounds: TournamentRound[];
  status: "playing" | "finished";
  /** Where the player ended; `null` while playing. */
  placement: TournamentPlacement | null;
  /** What was paid; `null` while playing. */
  prize: TournamentPrize | null;
}

/** Cards of a beaten enemy deck the winner may take one of (reference spec, section 12). */
export interface PendingSpoil {
  /** Game id of the match that earned it. */
  matchId: string;
  options: SpoilCard[];
}

export interface SpoilCard {
  /** Printing key (`SET:number`, never foil). */
  key: string;
  name: string;
  rarity: Rarity;
}

export interface QuickState {
  /** Last difficulty the player picked. */
  lastDifficulty: SelectableAiDifficulty;
  /** Enemies drawn so far; part of the enemy seed, so "draw another" gives a new one. */
  enemiesDrawn: number;
  /** Local day (`YYYY-MM-DD`) of the last first-win-of-the-day bonus; empty before the first. */
  lastFirstWinDay: string;
  /** Matches started so far; part of the objectives seed, so each match draws new ones. */
  matchesStarted: number;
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
  /** The two objectives drawn for this match (Phase 6); none in a tournament match. */
  objectives: ObjectiveId[];
  /** Colors in the player's deck when the match began; 0 when unknown (feeds the deck missions). */
  deckColors: number;
  /** Set for a tournament match: which tournament and which round (0 = quarterfinal). */
  tournament: { id: string; round: number } | null;
}

/** Numbers read from the game's events (what objectives are judged on). */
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
  /** Gold of the objectives met, before the multiplier. */
  objectives: number;
  multiplier: number;
  /** `round((base + firstWin + objectives) * multiplier)`. */
  total: number;
}

/** What one objective paid. */
export type ObjectiveReward = { gold: number } | { wildcard: WildcardRarity };

export interface ObjectiveOutcome {
  id: ObjectiveId;
  met: boolean;
  /** `null` when the objective was not met. */
  reward: ObjectiveReward | null;
}

export interface MatchRecord {
  id: string;
  endedAt: string;
  result: MatchResult;
  /** Left, closed the app or timed out instead of playing to the end. */
  abandoned: boolean;
  deckId: string;
  deckName: string;
  format: DeckFormat;
  enemySet: string;
  enemyColors: readonly string[];
  difficulty: SelectableAiDifficulty;
  /** A tournament match pays no gold of its own: the prize is the payment. */
  tournament: boolean;
  gold: GoldBreakdown;
  stats: MatchStats | null;
  /** How each objective ended; empty for a match played before Phase 6. */
  objectives: ObjectiveOutcome[];
  /** Whether a spoil offer was earned (it is in `pendingSpoils` until chosen). */
  spoilsOffered: boolean;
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
  /** Tournaments entered; numbers them for the seeds. */
  tournaments: number;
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
