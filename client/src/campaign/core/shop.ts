import { SHOP_PRICES } from "../config/campaignConfig";
import { pickOne } from "./rng";
import { grantBoosters } from "./sealed";
import type { CampaignSave } from "./types";

export type BoosterBundle = 1 | 10;

/** Boosters of one edition, or each from a random edition. */
export type BoosterPurchase =
  | { kind: "edition"; setCode: string; bundle: BoosterBundle }
  | { kind: "random"; bundle: BoosterBundle };

export function boosterPrice(purchase: BoosterPurchase): number {
  if (purchase.kind === "random") {
    return purchase.bundle === 10 ? SHOP_PRICES.randomBoosterTen : SHOP_PRICES.randomBooster;
  }
  return purchase.bundle === 10 ? SHOP_PRICES.boosterTen : SHOP_PRICES.booster;
}

export type BuyRefusal = "insufficient-gold" | "unknown-edition" | "no-editions";
export type BuyResult = { ok: true; save: CampaignSave } | { ok: false; reason: BuyRefusal };

/**
 * Buys closed boosters. `editions` is the list of editions that can be sold
 * (codes, in a stable order). Each booster gets its seed now, at purchase.
 */
export function buyBoosters(
  save: CampaignSave,
  purchase: BoosterPurchase,
  editions: readonly string[],
  now: string,
): BuyResult {
  if (editions.length === 0) return { ok: false, reason: "no-editions" };
  const price = boosterPrice(purchase);
  if (save.gold < price) return { ok: false, reason: "insufficient-gold" };

  let rngState = save.rngState;
  const setCodes: string[] = [];
  if (purchase.kind === "edition") {
    const code = purchase.setCode.toUpperCase();
    if (!editions.includes(code)) return { ok: false, reason: "unknown-edition" };
    for (let n = 0; n < purchase.bundle; n += 1) setCodes.push(code);
  } else {
    for (let n = 0; n < purchase.bundle; n += 1) {
      const draw = pickOne(rngState, editions);
      rngState = draw.state;
      setCodes.push(draw.value);
    }
  }
  const paid = { ...save, gold: save.gold - price, rngState, updatedAt: now };
  return { ok: true, save: grantBoosters(paid, setCodes) };
}
