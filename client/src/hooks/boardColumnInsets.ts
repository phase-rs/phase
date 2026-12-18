import { useLayoutEffect, type RefObject } from "react";

/** The horizontal offset a transform adds to the element (a screen shake, a
 *  lane glide), so a box measured from it follows the board's layout, not a
 *  frame of its motion. */
function translateX(element: HTMLElement): number {
  const transform = getComputedStyle(element).transform;
  if (!transform || transform === "none" || typeof DOMMatrixReadOnly === "undefined") return 0;
  return new DOMMatrixReadOnly(transform).m41;
}

/**
 * The board column's left and right edges as insets from the viewport's, from
 * its layout box rather than a frame of its motion: the column shakes, and the
 * board frame inside it glides (useLaneGlide). A column with no box (not laid
 * out yet) reports no inset, so the caller falls back to the whole screen.
 * The game log docked beside the board narrows it from the right.
 */
export function boardColumnInsets(element: HTMLElement): { left: number; right: number } {
  const box = element.getBoundingClientRect();
  if (!box.width) return { left: 0, right: 0 };
  const column = element.closest<HTMLElement>("[data-game-board-column]") ?? element;
  let shift = translateX(column);
  for (let node = element; node !== column; node = node.parentElement!) shift += translateX(node);
  return { left: box.left - shift, right: window.innerWidth - (box.right - shift) };
}

/**
 * Publishes the board column's edges as `--game-board-left` and
 * `--game-board-right` on `targetRef` (the page's body portal, whose overlays
 * span the whole window), so a live board cue can centre on the board with the
 * `game-board-x` and `game-board-center-x` utilities instead of on the window.
 * Kept current while mounted: the column narrows when the game log docks and
 * widens when it closes. An element attached after mount is picked up on the
 * next frame. Writes only changed values; no component rerenders. The two
 * elements are expected to live as long as the page that owns the hook (the
 * board column and the portal wrapper are unconditional in GamePage): the pair
 * found first is the pair followed.
 */
export function usePublishBoardInsets(
  boardRef: RefObject<HTMLElement | null>,
  targetRef: RefObject<HTMLElement | null>,
  // Publish in the same commit as a track change. A ResizeObserver alone
  // misses an origin-only swap and runs after animation frame readers.
  gridColumns?: string,
) {
  useLayoutEffect(() => {
    let frame = 0;
    let detach = () => {};
    const attach = () => {
      const board = boardRef.current;
      const target = targetRef.current;
      if (!board || !target) {
        frame = requestAnimationFrame(attach);
        return;
      }
      let left = Number.NaN;
      let right = Number.NaN;
      const measure = () => {
        const next = boardColumnInsets(board);
        if (next.left !== left) target.style.setProperty("--game-board-left", `${next.left}px`);
        if (next.right !== right) target.style.setProperty("--game-board-right", `${next.right}px`);
        left = next.left;
        right = next.right;
      };
      measure();
      const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
      observer?.observe(board);
      window.addEventListener("resize", measure);
      detach = () => {
        observer?.disconnect();
        window.removeEventListener("resize", measure);
        target.style.removeProperty("--game-board-left");
        target.style.removeProperty("--game-board-right");
      };
    };
    attach();
    return () => {
      cancelAnimationFrame(frame);
      detach();
    };
  }, [boardRef, targetRef, gridColumns]);
}
