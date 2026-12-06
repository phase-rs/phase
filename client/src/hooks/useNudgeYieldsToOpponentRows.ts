import { useEffect, useRef, useState } from "react";

import { observeViewportSize } from "../utils/screenScale.ts";

/** A rectangle in viewport pixels, as `getBoundingClientRect` returns it. */
export interface Box {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/**
 * Whether the action rail, with the Learn Flow nudge in it, would sit over an
 * opponent's battlefield rows. The rail is bottom-anchored, so the nudge adds
 * its height to the rail's top edge; `nudgeHeight` is that height (box plus the
 * column gap), last measured while the nudge was shown, so the answer is the
 * same whether the nudge is shown right now or not (no flicker).
 */
export function nudgeWouldCoverOpponentRows(
  rail: Box,
  nudgeShown: boolean,
  nudgeHeight: number,
  opponentRows: readonly Box[],
): boolean {
  if (nudgeHeight <= 0) return false;
  const topWithNudge = nudgeShown ? rail.top : rail.top - nudgeHeight;
  return opponentRows.some((row) =>
    row.right > rail.left && row.left < rail.right
    && row.bottom > topWithNudge && row.top < rail.bottom);
}

const RAIL_SELECTOR = "[data-mobile-action-right]";
const NUDGE_SELECTOR = "[data-flow-help-nudge]";
const OPPONENT_ROWS_SELECTOR = "[data-opponent-rows-scroller]";

/**
 * The Learn Flow nudge yields (is not drawn) only while drawing it would push
 * the action rail over an opponent's battlefield rows, so a land or an
 * attached card there is never covered. Everywhere the rail has room it shows
 * as before. Measured from the live rectangles, never a height constant.
 */
export function useNudgeYieldsToOpponentRows(nudgeWanted: boolean): boolean {
  const [yields, setYields] = useState(false);
  const nudgeHeight = useRef(0);

  useEffect(() => {
    if (!nudgeWanted) {
      setYields(false);
      return;
    }
    const measure = () => {
      const rail = document.querySelector<HTMLElement>(RAIL_SELECTOR);
      if (!rail) return;
      const nudge = rail.querySelector<HTMLElement>(NUDGE_SELECTOR);
      if (nudge) {
        const gap = Number.parseFloat(getComputedStyle(rail).rowGap) || 0;
        nudgeHeight.current = nudge.getBoundingClientRect().height + gap;
      }
      const rows = Array.from(document.querySelectorAll<HTMLElement>(OPPONENT_ROWS_SELECTOR))
        .map((row) => row.getBoundingClientRect());
      setYields(nudgeWouldCoverOpponentRows(rail.getBoundingClientRect(), nudge !== null, nudgeHeight.current, rows));
    };
    measure();
    const rail = document.querySelector<HTMLElement>(RAIL_SELECTOR);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    if (rail && observer) observer.observe(rail);
    const stopViewport = observeViewportSize(measure);
    return () => {
      observer?.disconnect();
      stopViewport();
    };
  }, [nudgeWanted]);

  return nudgeWanted && yields;
}
