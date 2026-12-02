import { useEffect, useRef, useState } from "react";

import type { BlockerAssignmentPair } from "../adapter/types.ts";
import { objectAnchorSelector } from "../utils/objectAnchorSelector.ts";
import { visibleRect } from "../utils/visibleRect.ts";

export interface LinePosition {
  from: { x: number; y: number };
  to: { x: number; y: number };
  length: number;
}

/** RAF polling for element positions — stabilizes after 10 unchanged frames. */
export function useRafPositions(
  pairs: readonly BlockerAssignmentPair[],
): Map<string, LinePosition> {
  const [positions, setPositions] = useState<Map<string, LinePosition>>(new Map());
  const prevRectsRef = useRef<Map<string, DOMRect>>(new Map());
  const stableCountRef = useRef(0);

  useEffect(() => {
    if (pairs.length === 0) {
      setPositions(new Map());
      return;
    }

    stableCountRef.current = 0;
    prevRectsRef.current = new Map();
    let rafId = 0;

    function poll() {
      const currentRects = new Map<string, DOMRect>();
      let changed = false;

      for (const [fromId, toId] of pairs) {
        for (const id of [fromId, toId]) {
          const key = String(id);
          if (currentRects.has(key)) continue;
          const el = document.querySelector(objectAnchorSelector(id));
          if (!el) continue;
          const rect = visibleRect(el);
          currentRects.set(key, rect);
          const prev = prevRectsRef.current.get(key);
          if (
            !prev ||
            Math.abs(prev.left - rect.left) > 0.5 ||
            Math.abs(prev.top - rect.top) > 0.5 ||
            Math.abs(prev.width - rect.width) > 0.5 ||
            Math.abs(prev.height - rect.height) > 0.5
          ) {
            changed = true;
          }
        }
      }

      if (changed) {
        stableCountRef.current = 0;
      } else {
        stableCountRef.current++;
      }

      prevRectsRef.current = currentRects;

      const next = new Map<string, LinePosition>();
      for (const [fromId, toId] of pairs) {
        const fromRect = currentRects.get(String(fromId));
        const toRect = currentRects.get(String(toId));
        if (!fromRect || !toRect) continue;
        const from = {
          x: fromRect.left + fromRect.width / 2,
          y: fromRect.top + fromRect.height / 2,
        };
        const to = {
          x: toRect.left + toRect.width / 2,
          y: toRect.top + toRect.height / 2,
        };
        const dx = to.x - from.x;
        const dy = to.y - from.y;
        next.set(`${fromId}:${toId}`, { from, to, length: Math.sqrt(dx * dx + dy * dy) });
      }
      setPositions(next);

      // Stop polling after 10 stable frames
      if (stableCountRef.current < 10) {
        rafId = requestAnimationFrame(poll);
      } else {
        rafId = 0;
      }
    }

    const restartPolling = () => {
      if (rafId !== 0) cancelAnimationFrame(rafId);
      stableCountRef.current = 0;
      prevRectsRef.current = new Map();
      rafId = requestAnimationFrame(poll);
    };

    restartPolling();
    // Capture-phase `scroll` catches scrolling inside inner containers (e.g. the
    // crowded-creature overflow grid) where cards move but `resize` never fires;
    // without it, the stabilized line endpoints freeze and desync from the cards.
    window.addEventListener("resize", restartPolling);
    window.visualViewport?.addEventListener("resize", restartPolling);
    window.addEventListener("scroll", restartPolling, true);

    return () => {
      if (rafId !== 0) cancelAnimationFrame(rafId);
      window.removeEventListener("resize", restartPolling);
      window.visualViewport?.removeEventListener("resize", restartPolling);
      window.removeEventListener("scroll", restartPolling, true);
    };
  }, [pairs]);

  return positions;
}
