import type { CardCatalog } from "./deck";
import type { CampaignSave, MatchRecord } from "./types";

/** Matches and wins of one group (a deck, an enemy color). */
export interface WinTally {
  label: string;
  played: number;
  wins: number;
}

export interface CardUse {
  key: string;
  name: string;
  /** Copies summed over the winning matches played with decks that still exist. */
  copies: number;
}

export interface EditionHoldings {
  setCode: string;
  /** Copies owned, foils included. */
  copies: number;
  /** Different printings owned. */
  unique: number;
}

/** Everything the statistics screen shows. No rank, rating or level (reference spec, section 16). */
export interface CampaignStats {
  played: number;
  wins: number;
  /** `wins / played`, or `null` before the first match. */
  winRate: number | null;
  /** Wins in a row ending at the latest match (0 when the latest was lost). */
  currentStreak: number;
  bestStreak: number;
  byDeck: WinTally[];
  byEnemyColor: WinTally[];
  /** Gold paid by the matches still in the history (the history keeps the last 200). */
  totalGold: number;
  topCards: CardUse[];
  boostersOpened: number;
  /** Copies owned of rare and mythic cards. */
  rareOwned: number;
  mythicOwned: number;
  byEdition: EditionHoldings[];
}

const TOP_CARDS = 10;

const bySize = (a: WinTally, b: WinTally): number => b.played - a.played || a.label.localeCompare(b.label);

function tally(records: readonly MatchRecord[], groupsOf: (record: MatchRecord) => readonly string[]): WinTally[] {
  const groups = new Map<string, WinTally>();
  for (const record of records) {
    for (const label of groupsOf(record)) {
      const group = groups.get(label) ?? { label, played: 0, wins: 0 };
      group.played += 1;
      if (record.result === "win") group.wins += 1;
      groups.set(label, group);
    }
  }
  return [...groups.values()].sort(bySize);
}

/** Longest and latest run of wins; `history` is newest first. */
function streaks(history: readonly MatchRecord[]): { current: number; best: number } {
  let current = 0;
  let counting = true;
  let best = 0;
  let run = 0;
  for (const record of history) {
    if (record.result === "win") {
      run += 1;
      best = Math.max(best, run);
      if (counting) current += 1;
    } else {
      run = 0;
      counting = false;
    }
  }
  return { current, best };
}

/** Statistics of a campaign, from its history and inventory only. `catalog` gives card names and rarities. */
export function computeStats(save: CampaignSave, catalog: CardCatalog): CampaignStats {
  const history = save.history;
  const wins = history.filter((r) => r.result === "win").length;
  const { current, best } = streaks(history);

  const decks = new Map(save.decks.map((deck) => [deck.id, deck]));
  const used = new Map<string, number>();
  for (const record of history) {
    if (record.result !== "win") continue;
    const deck = decks.get(record.deckId);
    if (!deck) continue;
    for (const [key, copies] of Object.entries(deck.main)) used.set(key, (used.get(key) ?? 0) + copies);
  }
  const topCards = [...used.entries()]
    .map(([key, copies]) => ({ key, name: catalog[key]?.name ?? key, copies }))
    .sort((a, b) => b.copies - a.copies || a.name.localeCompare(b.name))
    .slice(0, TOP_CARDS);

  let rareOwned = 0;
  let mythicOwned = 0;
  const editions = new Map<string, EditionHoldings>();
  for (const [inventoryKey, copies] of Object.entries(save.inventory)) {
    const key = inventoryKey.replace(/:foil$/, "");
    const setCode = key.split(":")[0];
    const rarity = catalog[key]?.rarity;
    if (rarity === "rare") rareOwned += copies;
    if (rarity === "mythic") mythicOwned += copies;
    const holding = editions.get(setCode) ?? { setCode, copies: 0, unique: 0 };
    holding.copies += copies;
    holding.unique += 1;
    editions.set(setCode, holding);
  }

  return {
    played: history.length,
    wins,
    winRate: history.length === 0 ? null : wins / history.length,
    currentStreak: current,
    bestStreak: best,
    byDeck: tally(history, (r) => [r.deckName]),
    byEnemyColor: tally(history, (r) => r.enemyColors),
    totalGold: history.reduce((sum, r) => sum + r.gold.total, 0),
    topCards,
    boostersOpened: save.counters.boostersOpened,
    rareOwned,
    mythicOwned,
    byEdition: [...editions.values()].sort((a, b) => b.copies - a.copies || a.setCode.localeCompare(b.setCode)),
  };
}
