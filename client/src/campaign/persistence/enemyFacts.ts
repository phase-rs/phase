import { loadScryfallData } from "../../services/scryfall";
import type { EnemyFactsLookup } from "../core/enemyDeck";

const numeric = (value: string | null | undefined): number | null => {
  if (value == null) return null;
  const n = Number(value);
  return Number.isFinite(n) ? n : null;
};

/**
 * Card facts for the enemy builder, from the generated `scryfall-data.json`.
 * Power and toughness are only present for some entries there, so they are
 * `null` when absent (the creature quota uses the type line instead).
 * `null` when that file is not available.
 */
export async function loadEnemyFacts(): Promise<EnemyFactsLookup | null> {
  const data = await loadScryfallData();
  if (!data) return null;
  return (name) => {
    const entry = data[name.toLowerCase()] ?? data[name.split(" // ")[0].toLowerCase()];
    if (!entry) return null;
    return {
      manaCost: entry.mana_cost,
      typeLine: entry.type_line,
      power: numeric(entry.power),
      toughness: numeric(entry.toughness),
      keywords: entry.keywords,
    };
  };
}
