import { useLayoutEffect, useState } from "react";

import type { WidgetReleaseLimits } from "./useDraggableWidget.ts";

/** The action rail's release limits, and the largest drawn scale that still fits the board. */
export interface RailDragBounds {
  limits: WidgetReleaseLimits | undefined;
  fitScale: number;
}

/**
 * The upright rail's left cluster in rem of the root font. The widest compact phase label in
 * the shipped locales (ja Cleanup "クリーンナップ", 7 full-width glyphs at 10px; it BeginCombat
 * "Combattimento" is about as wide) gives a chip of about 120px: 2px border, 16px padding,
 * 6px dot, 12px icon, two 6px gaps and ~72px of tracked text. The row's 6px gap and its two
 * 44px mode/manual buttons add 94px: ~214px, 13.4rem, rounded up to 14rem for font-metric
 * slack. It is fixed, so the fit never depends on the step name or locale.
 */
const LEFT_ROW_RESERVE_REM = 14;

/**
 * How far the action rail may stand from its dock: where a drag lands, and a saved offset, keep its
 * whole painted box inside the board column, which ends where the game log begins. The drag itself
 * follows the pointer as before; a saved offset is shown inside the limits whenever they change (the
 * log opening, a resize), without rewriting what was saved. The docked place itself is always allowed.
 * At every size: a place saved on a wide screen applies on a narrow one too. `fitScale` is the largest
 * drawn scale (never below 1) that keeps the rail's content inside the board; the saved scale is untouched.
 */
export function useRailDragBounds(enabled: boolean): RailDragBounds {
  const [limits, setLimits] = useState<WidgetReleaseLimits | undefined>();
  const [fitScale, setFitScale] = useState(Infinity);
  useLayoutEffect(() => {
    if (!enabled) return;
    const rail = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']");
    const board = document.querySelector<HTMLElement>("[data-game-board-column]");
    if (!rail || !board) return;
    const controls = rail.querySelector<HTMLElement>("[data-mobile-action-right]");
    let frame = 0;
    const measure = () => {
      frame = 0;
      const box = rail.getBoundingClientRect();
      const room = board.getBoundingClientRect();
      if (!box.width || !room.width) return;
      const styles = getComputedStyle(rail);
      const { transform } = styles;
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
      // Scaling cannot reclaim the gap the docked (untranslated) box leaves at the board's right
      // and bottom edges: the desktop column rail anchors its scale at bottom right (GamePage's
      // transformOrigin), the upright phone rail at bottom centre (index.css).
      const usableW = room.width - next.right;
      const usableH = room.height - next.bottom;
      // Natural (unscaled) size: offsetWidth/offsetHeight ignore the Flex Layout scale transform.
      // The upright portrait rail is a row whose width the viewport fixes, so its clusters get
      // squashed: its natural width is its padding, the fixed left-row reserve (widest compact
      // phase chip + the 6px row gap + two 44px buttons; no step name or locale can widen it),
      // the rail's own gap and the right cluster's measured width. The desktop column rail is
      // measured as it stands.
      const upright = styles.flexDirection === "row";
      const rootFontSize = Number.parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
      const needW = upright
        ? Number.parseFloat(styles.paddingLeft) + LEFT_ROW_RESERVE_REM * rootFontSize
          + (Number.parseFloat(styles.columnGap) || 0) + (controls?.offsetWidth ?? 0)
          + Number.parseFloat(styles.paddingRight)
        : rail.offsetWidth;
      const needH = rail.offsetHeight;
      if (!needW || !needH) return;
      const nextFit = Math.max(1, Math.min(usableW / needW, usableH / needH));
      setFitScale((prevFit) => (prevFit === nextFit ? prevFit : nextFit));
    };
    const schedule = () => { frame ||= requestAnimationFrame(measure); };
    const observer = new ResizeObserver(schedule);
    observer.observe(rail);
    // A full-width rail keeps its size while its controls change theirs.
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
