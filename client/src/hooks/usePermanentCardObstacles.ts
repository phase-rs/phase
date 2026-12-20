import { useMemo } from "react";

import type { ArcObstacle, CardBand } from "../components/targeting/arcPath.ts";
import { useLiveElementRects, type LiveRect } from "./useLiveElementRects.ts";

const elementKeys = new WeakMap<Element, number>();
let nextElementKey = 0;
const EMPTY: readonly ArcObstacle[] = [];
const KEY_PREFIX = "permanent:";
const COUNT_KEY_PREFIX = "count:";
const OVERHANG_KEY_PREFIX = "overhang:";

function keyFor(element: Element): number {
  let key = elementKeys.get(element);
  if (key === undefined) {
    key = ++nextElementKey;
    elementKeys.set(element, key);
  }
  return key;
}

/** The badge's rect in the card's own (unturned) frame, as shares of the
 *  card's width and height from its top-left. Both boxes are inverse-rotated
 *  about the card centre so a tapped or tilted pile keeps the badge on its
 *  matching corner instead of the axis-aligned bounds. */
function countBandInCardFrame(card: LiveRect, badge: LiveRect): CardBand | undefined {
  const cardWidth = card.outline ? card.outline.width : card.width;
  const cardHeight = card.outline ? card.outline.height : card.height;
  if (cardWidth <= 0 || cardHeight <= 0) return undefined;
  const radians = card.outline ? (card.outline.angleDeg * Math.PI) / 180 : 0;
  const cos = Math.cos(radians);
  const sin = Math.sin(radians);
  const dx = badge.left + badge.width / 2 - (card.left + card.width / 2);
  const dy = badge.top + badge.height / 2 - (card.top + card.height / 2);
  const localX = dx * cos + dy * sin;
  const localY = -dx * sin + dy * cos;
  const badgeWidth = badge.outline ? badge.outline.width : badge.width;
  const badgeHeight = badge.outline ? badge.outline.height : badge.height;
  return {
    left: 0.5 + (localX - badgeWidth / 2) / cardWidth,
    top: 0.5 + (localY - badgeHeight / 2) / cardHeight,
    right: 0.5 + (localX + badgeWidth / 2) / cardWidth,
    bottom: 0.5 + (localY + badgeHeight / 2) / cardHeight,
  };
}

/**
 * Live card rects for arrow routing. Measured through {@link useLiveElementRects}
 * exactly like arrow anchors, so scroll clipping and tilted outlines match the
 * endpoints; each `[data-permanent-card]` is one obstacle carrying the
 * representative's id and every covered id it stands for (`data-grouped-ids`),
 * so excluding any pile member excludes the obstacle. A collapsed pile's
 * `[data-pile-count]` badge is measured alongside its card and carried as a
 * card-frame band, so arrows avoid the count control like the name and P/T
 * boxes. The viewer's bottom-row overhang badge is a sibling of the card, so
 * it is measured as its own obstacle covering its whole rect and carries the
 * card's ids.
 */
export function usePermanentCardObstacles(enabled: boolean): readonly ArcObstacle[] {
  const anchors = new Map<string, readonly (string | Element)[]>();
  if (enabled && typeof document !== "undefined") {
    for (const element of document.querySelectorAll("[data-permanent-card]")) {
      const representative = element.getAttribute("data-permanent-card")
        ?? element.getAttribute("data-object-id")
        ?? "";
      const grouped = element.getAttribute("data-grouped-ids");
      const ids = Array.from(new Set([
        representative,
        ...(grouped ? grouped.split(/\s+/) : []),
      ].filter((id) => id.length > 0)));
      const cardKey = keyFor(element);
      anchors.set(`${KEY_PREFIX}${cardKey}:${ids.join(" ")}`, [element]);
      const badge = element.querySelector("[data-pile-count]");
      if (badge) anchors.set(`${COUNT_KEY_PREFIX}${cardKey}`, [badge]);
      const overhang = element.parentElement
        ? Array.from(element.parentElement.children).find((sibling) => (
          sibling.hasAttribute("data-pile-count-overhang")
        ))
        : undefined;
      if (overhang) {
        anchors.set(`${OVERHANG_KEY_PREFIX}${cardKey}:${ids.join(" ")}`, [overhang]);
      }
    }
  }
  const rects = useLiveElementRects(anchors);

  return useMemo(() => {
    if (rects.size === 0) return EMPTY;
    const countRects = new Map<number, LiveRect>();
    for (const [key, rect] of rects) {
      if (!key.startsWith(COUNT_KEY_PREFIX)) continue;
      const cardKey = Number(key.slice(COUNT_KEY_PREFIX.length));
      if (Number.isFinite(cardKey)) countRects.set(cardKey, rect);
    }
    const obstacles: ArcObstacle[] = [];
    for (const [key, rect] of rects) {
      const isOverhang = key.startsWith(OVERHANG_KEY_PREFIX);
      if (!isOverhang && !key.startsWith(KEY_PREFIX)) continue;
      const prefix = isOverhang ? OVERHANG_KEY_PREFIX : KEY_PREFIX;
      const rest = key.slice(prefix.length);
      const separator = rest.indexOf(":");
      const cardKey = Number(separator >= 0 ? rest.slice(0, separator) : rest);
      const ids = (separator >= 0 ? rest.slice(separator + 1) : "").split(" ")
        .filter((id) => id.length > 0);
      if (isOverhang) {
        obstacles.push({
          id: ids[0],
          ids,
          left: rect.left,
          top: rect.top,
          width: rect.width,
          height: rect.height,
          ...(rect.outline ? { outline: rect.outline } : {}),
          countBand: { left: 0, top: 0, right: 1, bottom: 1 },
          // The card body is excluded when this pile is an arrow endpoint, but
          // its overhanging count badge must still keep tails off the control.
          countOnly: true,
        });
        continue;
      }
      const badgeRect = countRects.get(cardKey);
      const countBand = badgeRect ? countBandInCardFrame(rect, badgeRect) : undefined;
      obstacles.push({
        id: ids[0],
        ids,
        left: rect.left,
        top: rect.top,
        width: rect.width,
        height: rect.height,
        ...(rect.outline ? { outline: rect.outline } : {}),
        ...(countBand ? { countBand } : {}),
      });
    }
    return obstacles;
  }, [rects]);
}
