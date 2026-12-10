import type { BoosterCard } from "./boosters";

/** Card key (see `cardKey.ts`) → number of copies owned. */
export type Inventory = Readonly<Record<string, number>>;

/** Returns a new inventory with one copy added per listed card. */
export function addCards(inventory: Inventory, cards: readonly Pick<BoosterCard, "key">[]): Inventory {
  const next: Record<string, number> = { ...inventory };
  for (const { key } of cards) next[key] = (next[key] ?? 0) + 1;
  return next;
}

export function totalCards(inventory: Inventory): number {
  return Object.values(inventory).reduce((sum, count) => sum + count, 0);
}
