import { baseKey, foilKey } from "./cardKey";
import type { CardCatalog, CatalogCard } from "./deck";
import { eligibleCards } from "./eligibility";
import type { Inventory } from "./inventory";
import type { LimitedSetPool, Rarity } from "./limitedPool";

/** Every eligible printing of every edition, by printing key. */
export function buildCatalog(pools: Readonly<Record<string, LimitedSetPool>>): CardCatalog {
  const catalog: Record<string, CatalogCard> = {};
  for (const pool of Object.values(pools)) {
    for (const card of eligibleCards(pool)) catalog[card.key] = { key: card.key, setCode: card.setCode, name: card.name, rarity: card.rarity };
  }
  return catalog;
}

export interface OwnedCard extends CatalogCard {
  /** Non-foil copies. */
  normal: number;
  foil: number;
}

/** Printings in the inventory that the catalog knows, by name. Unknown keys are skipped, not lost. */
export function ownedCards(inventory: Inventory, catalog: CardCatalog): OwnedCard[] {
  const bases = new Set(Object.keys(inventory).map(baseKey));
  const out: OwnedCard[] = [];
  for (const key of bases) {
    const card = catalog[key];
    if (card) out.push({ ...card, normal: inventory[key] ?? 0, foil: inventory[foilKey(key)] ?? 0 });
  }
  return out.sort((a, b) => a.name.localeCompare(b.name) || a.key.localeCompare(b.key));
}

export type OwnershipFilter = "all" | "owned" | "missing";

export interface CollectionFilter {
  ownership: OwnershipFilter;
  rarity: Rarity | "all";
  /** Case-insensitive substring of the card name. */
  text: string;
}

export interface CollectionRow {
  key: string;
  name: string;
  collectorNumber: string;
  rarity: Rarity;
  normal: number;
  foil: number;
}

/** Rows of one edition for the collection screen, in collector-number order. */
export function collectionRows(
  pool: LimitedSetPool,
  inventory: Inventory,
  filter: CollectionFilter,
): CollectionRow[] {
  const text = filter.text.trim().toLowerCase();
  return eligibleCards(pool)
    .map((card) => ({
      key: card.key,
      name: card.name,
      collectorNumber: card.collectorNumber,
      rarity: card.rarity,
      normal: inventory[card.key] ?? 0,
      foil: inventory[foilKey(card.key)] ?? 0,
    }))
    .filter((row) => {
      const have = row.normal + row.foil > 0;
      if (filter.ownership === "owned" && !have) return false;
      if (filter.ownership === "missing" && have) return false;
      if (filter.rarity !== "all" && row.rarity !== filter.rarity) return false;
      return text === "" || row.name.toLowerCase().includes(text);
    })
    .sort((a, b) => a.collectorNumber.localeCompare(b.collectorNumber, undefined, { numeric: true }));
}
