import { useEffect } from "react";

import { warmGrowPrintings } from "../animation/growEligibility.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";

/** Loads the printing lists of cards in hand and on the stack, so that one
 *  played from there already knows whether it can grow into its tile. */
export function useWarmGrowPrintings(): void {
  const objects = useGameStore((s) => s.gameState?.objects);
  const artCrop = usePreferencesStore((s) => s.battlefieldCardDisplay === "art_crop");
  useEffect(() => {
    if (!artCrop || !objects) return;
    for (const obj of Object.values(objects)) {
      if (obj.zone === "Hand" || obj.zone === "Stack") warmGrowPrintings(obj.id);
    }
  }, [artCrop, objects]);
}
