import { useLayoutEffect, useState } from "react";

import type { WidgetReleaseLimits } from "./useDraggableWidget.ts";

/**
 * How far the action rail may stand sideways: where a drag lands, and a saved offset, keep its painted
 * box inside the board column, which ends where the game log begins. The drag itself follows the
 * pointer as before; a saved offset is shown inside the limits whenever they change (the log opening,
 * a resize), without rewriting what was saved. The docked place itself is always allowed. Only where
 * the desktop rail stands beside the board; a phone's full-width rail keeps its own layout.
 */
export function useRailDragBounds(enabled: boolean): WidgetReleaseLimits | undefined {
  const [limits, setLimits] = useState<WidgetReleaseLimits | undefined>();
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
      // Where the rail would stand with no drag: its painted left edge less the drag's translation.
      const anchorLeft = box.left - new DOMMatrixReadOnly(transform === "none" ? undefined : transform).e;
      const left = Math.min(0, Math.round(room.left - anchorLeft));
      const right = Math.max(0, Math.round(room.right - box.width - anchorLeft));
      setLimits((prev) => (prev && prev.left === left && prev.right === right ? prev : { left, right }));
    };
    const schedule = () => { frame ||= requestAnimationFrame(measure); };
    const observer = new ResizeObserver(schedule);
    observer.observe(rail);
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
  return enabled ? limits : undefined;
}
