import { useLayoutEffect, useState } from "react";

import type { WidgetReleaseLimits } from "./useDraggableWidget.ts";

/** The action rail's release limits, and the largest drawn scale that still fits the board. */
export interface RailDragBounds {
  limits: WidgetReleaseLimits | undefined;
  fitScale: number;
}

/**
 * How far the action rail may stand from its dock: where a drag lands, and a saved offset, keep its
 * whole painted box inside the board column, which ends where the game log begins. The drag itself
 * follows the pointer as before; a saved offset is shown inside the limits whenever they change (the
 * log opening, a resize), without rewriting what was saved. The docked place itself is always allowed.
 * At every size: a place saved on a wide screen applies on a narrow one too. `fitScale` is the largest
 * drawn scale (never below 1) that keeps the rail's natural width and height inside the board; the
 * saved scale is untouched.
 */
export function useRailDragBounds(enabled: boolean): RailDragBounds {
  const [limits, setLimits] = useState<WidgetReleaseLimits | undefined>();
  const [fitScale, setFitScale] = useState(Infinity);
  useLayoutEffect(() => {
    if (!enabled) return;
    const rail = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']");
    const board = document.querySelector<HTMLElement>("[data-game-board-column]");
    if (!rail || !board) return;
    let frame = 0;
    const measure = () => {
      frame = 0;
      const box = rail.getBoundingClientRect();
      const room = board.getBoundingClientRect();
      if (!box.width || !room.width) return;
      const { transform } = getComputedStyle(rail);
      // Where a box would stand with no drag: its painted edge less the drag's translation.
      const { e: dx, f: dy } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
      // The board column clips, so a box past one of its edges can take focus and not be seen.
      const next = {
        left: Math.min(0, Math.round(room.left - (box.left - dx))),
        right: Math.max(0, Math.round(room.right - (box.right - dx))),
        top: Math.min(0, Math.round(room.top - (box.top - dy))),
        bottom: Math.max(0, Math.round(room.bottom - (box.bottom - dy))),
      };
      setLimits((prev) => (prev && prev.left === next.left && prev.right === next.right
        && prev.top === next.top && prev.bottom === next.bottom ? prev : next));
      // The rail at its natural size, unscaled: offsetWidth ignores the Flex Layout scale transform. The
      // full-width upright rail is a row whose width follows the drawn scale, so it is read at its
      // one-row width; inline !important outranks the portrait rule. The desktop column is read as it
      // stands: at max-content a one-time tip would run on one long line.
      const prev = rail.style.getPropertyValue("width");
      const prio = rail.style.getPropertyPriority("width");
      const upright = getComputedStyle(rail).flexDirection === "row";
      if (upright) rail.style.setProperty("width", "max-content", "important");
      const needW = rail.offsetWidth;
      const needH = rail.offsetHeight;
      if (upright) {
        if (prev) rail.style.setProperty("width", prev, prio);
        else rail.style.removeProperty("width");
        // Our own width write is not a style change to measure again.
        styled.takeRecords();
      }
      const nextFit = Math.max(1, Math.min(room.width / needW, room.height / needH));
      setFitScale((prevFit) => (prevFit === nextFit ? prevFit : nextFit));
    };
    const schedule = () => { frame ||= requestAnimationFrame(measure); };
    const observer = new ResizeObserver(schedule);
    observer.observe(rail);
    // A full-width rail keeps its size while its controls change theirs.
    const controls = rail.querySelector("[data-mobile-action-right]");
    if (controls) observer.observe(controls);
    observer.observe(board);
    observer.observe(document.documentElement);
    // Flex Layout scales the rail with a transform, which resizes nothing; it arrives as a style write.
    const styled = new MutationObserver(schedule);
    styled.observe(rail, { attributes: true, attributeFilter: ["style"] });
    measure();
    return () => {
      observer.disconnect();
      styled.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [enabled]);
  return enabled ? { limits, fitScale } : { limits: undefined, fitScale: Infinity };
}
