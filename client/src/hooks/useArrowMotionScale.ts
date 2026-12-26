import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { useMediaQuery } from "./useMediaQuery.ts";

/** How long arrows take to move, next to normal speed. 0 means at once. */
export function useArrowMotionScale(): number {
  const reduced = useMediaQuery("(prefers-reduced-motion: reduce)");
  const pace = usePreferencesStore(s => s.animationSpeedMultiplier);
  // Positive multipliers below 1 are faster than normal and must survive;
  // only zero and reduced motion take the no-animation path.
  return reduced || !(pace > 0) ? 0 : pace;
}
