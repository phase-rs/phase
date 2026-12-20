/** Unpaced draw clocks. Classic is also the fallback for a declined GL draw. */
export const DRAW_FLIGHT_MS = 340;
export const CLASSIC_DRAW_FLIGHT_MS = 450;
export const CARD_DRAW_FLIGHT_STAGGER_MS = 120;
/** Keep normal deals at the base gap; compress larger hands into this window. */
export const CARD_DRAW_MAX_STAGGER_MS = 840;
export const DRAW_LANDING_MS = 140;
/** Upper bound for the hand fan's layout motion after a draw lands. */
export const FAN_SETTLE_MAX_MS = 300;

export function drawMotionPreference(): MediaQueryList | undefined {
  return typeof window === "undefined" ? undefined : window.matchMedia?.("(prefers-reduced-motion: reduce)");
}

export function subscribeDrawMotion(notify: () => void): () => void {
  const query = drawMotionPreference();
  query?.addEventListener("change", notify);
  return () => query?.removeEventListener("change", notify);
}

export function skipsDrawMotion(): boolean {
  return drawMotionPreference()?.matches ?? false;
}
