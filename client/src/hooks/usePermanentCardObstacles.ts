import { useMemo } from "react";

import type { ArcObstacle } from "../components/targeting/arcPath.ts";
import { useLiveElementRects } from "./useLiveElementRects.ts";

const elementKeys = new WeakMap<Element, number>();
let nextElementKey = 0;
const EMPTY: readonly ArcObstacle[] = [];
const KEY_PREFIX = "permanent:";
const COUNT_KEY_PREFIX = "count:";

function keyFor(element: Element): number {
  let key = elementKeys.get(element);
  if (key === undefined) {
    key = ++nextElementKey;
    elementKeys.set(element, key);
  }
  return key;
}

/**
 * Live card rects for arrow routing. Measured through {@link useLiveElementRects}
 * exactly like arrow anchors, so scroll clipping and tilted outlines match the
 * endpoints; each `[data-permanent-card]` is one obstacle carrying the
 * representative's id and every covered id it stands for (`data-grouped-ids`),
 * so excluding any pile member excludes both the card body and its count.
 * Other counts remain protected rectangles at their own painted positions.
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
      const suffix = `${keyFor(element)}:${ids.join(" ")}`;
      anchors.set(`${KEY_PREFIX}${suffix}`, [element]);
      const badge = element.getAttribute("data-permanent-count-anchor") === "fan"
        ? element.closest("[data-staggered-group]")?.querySelector(":scope > [data-permanent-count]")
        : element.nextElementSibling;
      if (badge?.hasAttribute("data-permanent-count")) {
        anchors.set(`${COUNT_KEY_PREFIX}${suffix}`, [badge]);
      }
    }
  }
  const rects = useLiveElementRects(anchors);

  return useMemo(() => {
    if (rects.size === 0) return EMPTY;
    const obstacles: ArcObstacle[] = [];
    for (const [key, rect] of rects) {
      const isCount = key.startsWith(COUNT_KEY_PREFIX);
      const separator = key.indexOf(":", isCount ? COUNT_KEY_PREFIX.length : KEY_PREFIX.length);
      const ids = key.slice(separator + 1).split(" ").filter(Boolean);
      obstacles.push({
        id: ids[0],
        ids,
        left: rect.left,
        top: rect.top,
        width: rect.width,
        height: rect.height,
        ...(rect.outline ? { outline: rect.outline } : {}),
        ...(isCount ? { kind: "count-badge" as const } : {}),
      });
    }
    return obstacles;
  }, [rects]);
}
