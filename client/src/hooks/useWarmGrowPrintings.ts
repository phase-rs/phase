import { useEffect, useRef } from "react";

import { warmGrowPrintings } from "../animation/growEligibility.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";

/** Loads the printing lists of cards in hand and on the stack, so that one
 *  played from there already knows whether it can grow into its tile. */
export function useWarmGrowPrintings(): void {
  const objects = useGameStore((s) => s.gameState?.objects);
  const artCrop = usePreferencesStore((s) => s.battlefieldCardDisplay === "art_crop");
  // Asked once a card, so a list that failed to load is not fetched again on
  // every state update.
  const asked = useRef(new Set<string>());
  useEffect(() => {
    if (!artCrop || !objects) return;
    for (const obj of Object.values(objects)) {
      const key = `${obj.id}:${obj.name}`;
      if ((obj.zone !== "Hand" && obj.zone !== "Stack") || asked.current.has(key)) continue;
      asked.current.add(key);
      void warmGrowPrintings(obj.id);
    }
  }, [artCrop, objects]);
}
