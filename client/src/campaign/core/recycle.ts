import { RECYCLE_INPUT_COUNT, RECYCLE_KEEP_COPIES } from "../config/campaignConfig";
import { baseKey, foilKey } from "./cardKey";
import type { CardCatalog } from "./deck";
import { ownedCopies } from "./deck";
import { addCards } from "./inventory";
import { nextTier, rarityTier } from "./rarity";
import { createRng, hashSeed, pickOne } from "./rng";
import type { CampaignSave } from "./types";

export type RecycleRefusal =
  | "wrong-count"
  | "unknown-card"
  | "mixed"
  | "mythic"
  | "not-owned"
  | "in-deck"
  | "no-target";
export type RecycleResult = { ok: true; save: CampaignSave; received: string } | { ok: false; reason: RecycleRefusal };

/** Copies of each printing the decks use (main + sideboard); those are locked. */
export function copiesInDecks(save: CampaignSave): Map<string, number> {
  const used = new Map<string, number>();
  for (const deck of save.decks) {
    for (const zone of [deck.main, deck.side]) {
      for (const [key, count] of Object.entries(zone)) used.set(key, (used.get(key) ?? 0) + count);
    }
  }
  return used;
}

/**
 * Turns 10 cards of the same rarity and edition into 1 random card of the
 * next rarity from the same edition. `selection` maps inventory keys (foil
 * suffix allowed) to copies. The result is always non-foil. Free of charge;
 * the random pick depends only on the save's seed and the recycle counter.
 */
export function recycle(
  save: CampaignSave,
  selection: Readonly<Record<string, number>>,
  catalog: CardCatalog,
  now: string,
): RecycleResult {
  const entries = Object.entries(selection).filter(([, n]) => n > 0);
  if (entries.reduce((t, [, n]) => t + n, 0) !== RECYCLE_INPUT_COUNT) return { ok: false, reason: "wrong-count" };

  const chosen = entries.map(([key, n]) => ({ key, base: baseKey(key), n, card: catalog[baseKey(key)] }));
  if (chosen.some((c) => !c.card)) return { ok: false, reason: "unknown-card" };
  const first = chosen[0].card;
  const tier = rarityTier(first.rarity);
  if (chosen.some((c) => c.card.setCode !== first.setCode || rarityTier(c.card.rarity) !== tier)) {
    return { ok: false, reason: "mixed" };
  }
  const target = nextTier(tier);
  if (!target) return { ok: false, reason: "mythic" };
  if (chosen.some((c) => c.n > (save.inventory[c.key] ?? 0))) return { ok: false, reason: "not-owned" };

  const locked = copiesInDecks(save);
  const perPrinting = new Map<string, number>();
  for (const c of chosen) perPrinting.set(c.base, (perPrinting.get(c.base) ?? 0) + c.n);
  for (const [base, n] of perPrinting) {
    if (n > ownedCopies(save.inventory, base) - (locked.get(base) ?? 0)) return { ok: false, reason: "in-deck" };
  }

  const candidates = Object.values(catalog)
    .filter((c) => c.setCode === first.setCode && rarityTier(c.rarity) === target)
    .sort((a, b) => a.key.localeCompare(b.key));
  if (candidates.length === 0) return { ok: false, reason: "no-target" };
  const pick = pickOne(createRng(hashSeed(`${save.seed}:recycle:${save.counters.recycles}`)), candidates).value;

  const inventory: Record<string, number> = { ...save.inventory };
  for (const c of chosen) {
    const left = (inventory[c.key] ?? 0) - c.n;
    if (left > 0) inventory[c.key] = left;
    else delete inventory[c.key];
  }
  return {
    ok: true,
    received: pick.key,
    save: {
      ...save,
      inventory: addCards(inventory, [{ key: pick.key }]),
      counters: { ...save.counters, recycles: save.counters.recycles + 1 },
      updatedAt: now,
    },
  };
}

/**
 * "Recycle duplicates": ready-made selections of 10 taken from copies above
 * {@link RECYCLE_KEEP_COPIES} of a printing (outside decks), grouped by
 * edition and rarity. Non-foil copies go first. Mythics are skipped.
 */
export function duplicateSelections(save: CampaignSave, catalog: CardCatalog): Record<string, number>[] {
  const locked = copiesInDecks(save);
  const groups = new Map<string, string[]>(); // "SET|tier" -> expanded list of inventory keys
  const bases = [...new Set(Object.keys(save.inventory).map(baseKey))].sort();
  for (const base of bases) {
    const card = catalog[base];
    if (!card) continue;
    const tier = rarityTier(card.rarity);
    if (tier === "mythic") continue;
    const normal = save.inventory[base] ?? 0;
    const foil = save.inventory[foilKey(base)] ?? 0;
    const spare = Math.min(normal + foil - (locked.get(base) ?? 0) - RECYCLE_KEEP_COPIES, normal + foil);
    if (spare <= 0) continue;
    const fromNormal = Math.min(spare, normal);
    const list = groups.get(`${card.setCode}|${tier}`) ?? [];
    for (let i = 0; i < fromNormal; i += 1) list.push(base);
    for (let i = 0; i < spare - fromNormal; i += 1) list.push(foilKey(base));
    groups.set(`${card.setCode}|${tier}`, list);
  }
  const out: Record<string, number>[] = [];
  for (const list of groups.values()) {
    for (let at = 0; at + RECYCLE_INPUT_COUNT <= list.length; at += RECYCLE_INPUT_COUNT) {
      const selection: Record<string, number> = {};
      for (const key of list.slice(at, at + RECYCLE_INPUT_COUNT)) selection[key] = (selection[key] ?? 0) + 1;
      out.push(selection);
    }
  }
  return out;
}
