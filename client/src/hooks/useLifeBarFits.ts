import { useEffect, useState } from "react";

import { observeViewportSize } from "../utils/screenScale.ts";

/**
 * Where the life bar is drawn. It is hidden at phone sizes, where another panel
 * or control can cover it or its plate; the name and number stay at every size.
 * Howard 2026-12-06: "Life bars should just hide at resolutions they can't
 * reliably show."
 *
 * Shown from `LIFE_BAR_MIN_HEIGHT` up on desktop widths, and on narrower screens
 * only at tablet sizes (iPad mini is 744x1133).
 */
export const LIFE_BAR_MIN_HEIGHT = 510;
export const LIFE_BAR_MIN_WIDTH = 700;
const DESKTOP_WIDTH = 1024;
const TABLET_MIN_HEIGHT = 700;

function lifeBarFitsViewport(width: number, height: number): boolean {
  if (width < LIFE_BAR_MIN_WIDTH) return false;
  return height >= (width < DESKTOP_WIDTH ? TABLET_MIN_HEIGHT : LIFE_BAR_MIN_HEIGHT);
}

/** True when the viewport can draw the life bar reliably. */
export function useLifeBarFits(): boolean {
  const [fits, setFits] = useState(
    typeof window === "undefined" || lifeBarFitsViewport(window.innerWidth, window.innerHeight),
  );

  useEffect(
    () => observeViewportSize(() => setFits(lifeBarFitsViewport(window.innerWidth, window.innerHeight))),
    [],
  );

  return fits;
}
