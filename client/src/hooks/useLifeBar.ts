import type { PlayerId } from "../adapter/types.ts";
import { lifeBarModel, type LifeBarModel } from "../viewmodel/lifeBar.ts";
import { useDisplayedLife, type LifeReadout } from "./useDisplayedLife.ts";

/**
 * The displayed life readout plus its life-bar model for one seat. Both read the
 * same `useDisplayedLife` value, so the bar and the number can never disagree.
 */
export function useLifeBarModel(playerId: PlayerId): {
  readout: LifeReadout;
  model: LifeBarModel | null;
} {
  const readout = useDisplayedLife(playerId);
  return { readout, model: lifeBarModel(readout) };
}
