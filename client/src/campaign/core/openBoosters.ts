import { generateBooster, type BoosterCard } from "./boosters";
import { addCards } from "./inventory";
import type { LimitedSetPool } from "./limitedPool";
import type { CampaignSave } from "./types";

export interface OpenedBoosters {
  save: CampaignSave;
  /** One list of cards per booster, in opening order. */
  boosters: BoosterCard[][];
}

/**
 * Opens `count` boosters of `pool` for a campaign: advances the save's random
 * state and adds every card to the inventory. `now` is an ISO timestamp.
 */
export function openBoosters(
  save: CampaignSave,
  pool: LimitedSetPool,
  count: number,
  now: string,
): OpenedBoosters {
  if (!Number.isInteger(count) || count < 1) throw new RangeError("openBoosters: count must be >= 1");
  let rngState = save.rngState;
  let inventory = save.inventory;
  const boosters: BoosterCard[][] = [];
  for (let n = 0; n < count; n += 1) {
    const opened = generateBooster(rngState, pool);
    rngState = opened.state;
    inventory = addCards(inventory, opened.value);
    boosters.push(opened.value);
  }
  return { save: { ...save, rngState, inventory, updatedAt: now }, boosters };
}
