import { useMemo } from "react";

import { BLOCK_HEAD_SPACING, blockArrowEndpoints, type Point } from "../components/targeting/arcPath.ts";
import { ARROW_ENDPOINT_GAP } from "../components/targeting/arrowVisuals.ts";
import { screenScale } from "../utils/screenScale.ts";
import {
  useLiveElementRects,
  type AnchorSelectors,
  type LiveRect,
} from "./useLiveElementRects.ts";

/** One arrow: what it is called for growth/focus identity, and the DOM anchors
 *  to try for each end, most specific first. */
export interface ArrowLine {
  key: string;
  from: AnchorSelectors;
  to: AnchorSelectors;
}

export interface LinePosition {
  from: Point;
  to: Point;
  /** The measured source box (the blocker's card or the seat plate standing in
   *  for it), for routing a block arrow's tail along its visible outline. */
  sourceRect: LiveRect;
}

/**
 * Live endpoints for a list of arrows.
 *
 * Anchors are resolved through {@link useLiveElementRects}, so a block line
 * follows its two cards — or the HUD plates that stand in for off-screen seats
 * — instead of freezing at the end of an initial polling sweep.
 */
export function useRafPositions(
  lines: readonly ArrowLine[],
  scale: number = screenScale(),
): Map<string, LinePosition> {
  const anchors = useMemo(() => {
    const map = new Map<string, AnchorSelectors>();
    for (const line of lines) {
      const from = line.from[0];
      const to = line.to[0];
      if (from != null) map.set(from, line.from);
      if (to != null) map.set(to, line.to);
    }
    return map;
  }, [lines]);

  const rects = useLiveElementRects(anchors);

  return useMemo(() => {
    const positions = new Map<string, LinePosition>();
    const gap = ARROW_ENDPOINT_GAP * scale;
    // Blocks landing on one box spread their heads across it, ordered left to
    // right by blocker so the lines do not cross. The box is the one drawn on
    // screen, not the attacker: every creature hidden in a pile is drawn as the
    // pile, so two blocks into one pile land apart instead of on one spot.
    const byTarget = new Map<string, { key: string; fromRect: LiveRect; toRect: LiveRect }[]>();
    for (const line of lines) {
      const fromKey = line.from[0];
      const toKey = line.to[0];
      if (fromKey == null || toKey == null) continue;
      const fromRect = rects.get(fromKey);
      const toRect = rects.get(toKey);
      if (!fromRect || !toRect) continue;
      const landing = `${Math.round(toRect.left)},${Math.round(toRect.top)},${Math.round(toRect.width)},${Math.round(toRect.height)}`;
      const group = byTarget.get(landing) ?? [];
      group.push({ key: line.key, fromRect, toRect });
      byTarget.set(landing, group);
    }
    for (const group of byTarget.values()) {
      group.sort((a, b) => (a.fromRect.left + a.fromRect.width / 2) - (b.fromRect.left + b.fromRect.width / 2)
        || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
      group.forEach(({ key, fromRect, toRect }, index) => {
        // `to` is the visible tip's target; the router pulls the path end back
        // along the chosen route's actual end tangent by the head projection.
        const endpoints = blockArrowEndpoints(
          fromRect, toRect, gap, index, group.length, BLOCK_HEAD_SPACING * scale,
        );
        positions.set(key, { ...endpoints, sourceRect: fromRect });
      });
    }
    return positions;
  }, [lines, rects, scale]);
}
