import type { PlayerId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import {
  lifeBarModel,
  startingLifeForSeat,
  type LifeBarModel,
} from "../viewmodel/lifeBar.ts";
import { useDisplayedLife, type LifeReadout } from "./useDisplayedLife.ts";

/**
 * The displayed life readout plus its life-bar model for one seat. Both read the
 * same `useDisplayedLife` value, so the bar and the number can never disagree.
 */
export function useLifeBarModel(playerId: PlayerId): {
  readout: LifeReadout;
  /** The engine-published starting total the seat is drawn against, or null. */
  startingLife: number | null;
  model: LifeBarModel | null;
} {
  const gameState = useGameStore((state) => state.gameState);
  const readout = useDisplayedLife(playerId);
  const startingLife = startingLifeForSeat(gameState, playerId);
  return {
    readout,
    startingLife,
    model: lifeBarModel(readout, startingLife),
  };
}
