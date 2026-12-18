import { usePreferencesStore } from "../stores/preferencesStore.ts";

/** Length of the fade where moved controls land, in milliseconds. */
const FADE_IN_MS = 200;

/**
 * Fade an element in where it lands instead of moving it across the board.
 * Reduced motion, or animations switched off (speed 0), places it at once.
 */
export function fadeIn(element: HTMLElement | null): void {
  if (!element || typeof element.animate !== "function") return;
  if (typeof window !== "undefined" && typeof window.matchMedia === "function"
    && window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const speed = usePreferencesStore.getState().animationSpeedMultiplier;
  if (!(speed > 0)) return;
  element.animate([{ opacity: 0 }, { opacity: 1 }], { duration: FADE_IN_MS / speed });
}
