import { useReducedMotion } from "framer-motion";

import { usePreferencesStore } from "../stores/preferencesStore";
import { styleMotionAllowed } from "./applyUiStyle";

/** Whether the active interface style may animate, by the player's own motion settings. */
export function useStyleMotion(): boolean {
  const reducedMotion = useReducedMotion() ?? false;
  return usePreferencesStore((state) => styleMotionAllowed(state, reducedMotion));
}
