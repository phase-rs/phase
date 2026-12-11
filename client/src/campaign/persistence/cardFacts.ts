import { loadScryfallData } from "../../services/scryfall";
import type { DeckCardFacts } from "../core/deck";

/**
 * Mana cost and land-ness of a card by name, from the same generated
 * `scryfall-data.json` the rest of the app uses. `null` when that file is not
 * available; callers then simply do not offer "Suggest lands".
 */
export type CardFactsLookup = (cardName: string) => DeckCardFacts | null;

export async function loadCardFacts(): Promise<CardFactsLookup | null> {
  const data = await loadScryfallData();
  if (!data) return null;
  return (cardName) => {
    const entry = data[cardName.toLowerCase()] ?? data[cardName.split(" // ")[0].toLowerCase()];
    return entry ? { manaCost: entry.mana_cost, isLand: /\bLand\b/.test(entry.type_line) } : null;
  };
}
