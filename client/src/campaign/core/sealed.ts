import { nextInt } from "./rng";
import type { CampaignSave, SealedBooster } from "./types";

/**
 * Creates `count` closed boosters of an edition. Each gets its own seed drawn
 * from the save's random sequence right now, so when (or how often) the save
 * is reloaded never changes what is inside.
 */
export function grantBoosters(
  save: CampaignSave,
  setCodes: readonly string[],
  options: { kit?: boolean } = {},
): CampaignSave {
  let rngState = save.rngState;
  let created = save.counters.boostersCreated;
  const made: SealedBooster[] = [];
  for (const setCode of setCodes) {
    const draw = nextInt(rngState, 0, 0xffffffff);
    rngState = draw.state;
    created += 1;
    made.push({ id: `b${created}`, setCode, seed: draw.value, ...(options.kit ? { kit: true } : {}) });
  }
  return {
    ...save,
    rngState,
    sealedBoosters: [...save.sealedBoosters, ...made],
    counters: { ...save.counters, boostersCreated: created },
  };
}
