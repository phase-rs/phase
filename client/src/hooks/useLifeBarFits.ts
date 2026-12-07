import { useEffect, useState } from "react";

import { observeViewportSize } from "../utils/screenScale.ts";

/**
 * The shortest viewport height (CSS px) at which the life bar renders without
 * being covered by the priority controls or pushing its plate into them. The
 * number and the name stay at every size; only the bar is hidden below this.
 *
 * Measured on EMPTY tables only: the bar was forced on and every seat setup (2
 * players, 3 and 4 seats free-for-all, Two-Headed Giant) was resized across
 * widths 320 to 932 and heights 320 to 932 at scale 1 and 2 (`audit/series/
 * e13-handoff.md`, "Hide threshold"). At 500 and below the bar was covered or
 * its plate collided with a control; from 510 up an empty table was clean.
 * POPULATED tables (hand, lands, mana, creatures) are NOT clean above 510: the
 * populated sweep (`audit/series/e13-frames/sweep-populated/`) finds the bar
 * covered or its plate overlapping a control in cells up to 667px high and on
 * portrait four-seat phones at 932. So 510 is the first clean height of an empty
 * table, not a proven rule; the rule is Howard's decision.
 * Howard 2026-12-06: "Life bars should just hide at resolutions they can't
 * reliably show."
 */
export const LIFE_BAR_MIN_HEIGHT = 510;

/** True when the viewport is tall enough to draw the life bar reliably. */
export function useLifeBarFits(): boolean {
  const [fits, setFits] = useState(
    typeof window === "undefined" || window.innerHeight >= LIFE_BAR_MIN_HEIGHT,
  );

  useEffect(
    () => observeViewportSize(() => setFits(window.innerHeight >= LIFE_BAR_MIN_HEIGHT)),
    [],
  );

  return fits;
}
