import { useReducedMotion } from "framer-motion";
import { useSyncExternalStore } from "react";

import { skipsDrawMotion, subscribeDrawMotion } from "../animation/cardFlightTiming.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { stillPendingCastId } from "../viewmodel/pendingCast.ts";

/** The card the hand leaves out while it is being targeted. With motion on, the held copy in the
 *  stack slot (or at the side fallback) hides it through the flight veil; with motion off there
 *  is no held copy, and the stack entry alone stands for it. */
export function useStillPendingCast(): number | null {
  // The same rule as the overlay that shows the held copy, so the two never both show or hide.
  const mountReduced = useReducedMotion();
  const liveReduced = useSyncExternalStore(subscribeDrawMotion, skipsDrawMotion, () => false);
  const reducedMotion = mountReduced || liveReduced;
  const instant = usePreferencesStore((s) => s.animationSpeedMultiplier <= 0);
  return useGameStore((s) => reducedMotion || instant ? stillPendingCastId(s.waitingFor) : null);
}
