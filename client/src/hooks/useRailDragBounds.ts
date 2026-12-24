import { useLayoutEffect, useState } from "react";

import type { WidgetReleaseLimits } from "./useDraggableWidget.ts";

/**
 * How far the action rail may stand from its dock: where a drag lands, and a saved offset, keep its
 * painted box inside the board column, which ends where the game log begins. The drag itself follows the
 * pointer as before; a saved offset is shown inside the limits whenever they change (the log opening,
 * a resize), without rewriting what was saved. The docked place itself is always allowed. At every
 * size: a place saved on a wide screen applies on a narrow one too.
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
      // Where the rail would stand with no drag: its painted edges less the drag's translation.
      const matrix = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
      const anchorLeft = box.left - matrix.e;
      const anchorTop = box.top - matrix.f;
      // The board column clips, so a control past one of its edges can take focus and not be seen.
      const next = {
        left: Math.min(0, Math.round(room.left - anchorLeft)),
        right: Math.max(0, Math.round(room.right - box.width - anchorLeft)),
        top: Math.min(0, Math.round(room.top - anchorTop)),
        bottom: Math.max(0, Math.round(room.bottom - box.height - anchorTop)),
      };
      setLimits((prev) => (prev && prev.left === next.left && prev.right === next.right
        && prev.top === next.top && prev.bottom === next.bottom ? prev : next));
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
