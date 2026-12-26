import { useEffect, useRef } from "react";

import { useGrowWarmEnabled, warmGrowPrintings } from "../animation/growEligibility.ts";
import { subscribeEffectiveOffline } from "../stores/connectivityStore.ts";
import { useGameStore } from "../stores/gameStore.ts";

/** Loads the printing lists of cards in hand and on the stack, so that one
 *  played from there already knows whether it can grow into its tile. */
export function useWarmGrowPrintings(): void {
  const objects = useGameStore((s) => s.gameState?.objects);
  const enabled = useGrowWarmEnabled();
  // Asked once a card, so a list that failed to load is not fetched again on
  // every state update.
  const asked = useRef(new Set<string>());
  useEffect(() => subscribeEffectiveOffline((offline) => {
    if (offline) asked.current.clear();
  }), []);
  useEffect(() => {
    if (!enabled || !objects) return;
    for (const obj of Object.values(objects)) {
      const key = `${obj.id}:${obj.name}`;
      if ((obj.zone !== "Hand" && obj.zone !== "Stack")
        || obj.display_visible_to_viewer !== true
        || asked.current.has(key)) continue;
      if (warmGrowPrintings(obj.id)) asked.current.add(key);
    }
  }, [enabled, objects]);
}
