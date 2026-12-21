import { useLayoutEffect, useState } from "react";
import type { RectLike } from "../components/targeting/arcPath.ts";
import { observeViewportSize } from "../utils/screenScale.ts";

function findBoard(): HTMLElement | null {
  return typeof document === "undefined"
    ? null
    : document.querySelector<HTMLElement>("[data-game-board-column]");
}

function measureArrowBounds(board: HTMLElement | null): RectLike {
  if (typeof window === "undefined") return { left: 0, top: 0, width: 0, height: 0 };
  const viewport: RectLike = {
    left: 0,
    top: 0,
    width: window.innerWidth,
    height: window.innerHeight,
  };
  if (!board) return viewport;
  const rect = board.getBoundingClientRect();
  const left = Math.max(0, rect.left);
  const top = Math.max(0, rect.top);
  const right = Math.min(window.innerWidth, rect.right);
  const bottom = Math.min(window.innerHeight, rect.bottom);
  if (right <= left || bottom <= top) return viewport;
  return { left, top, width: right - left, height: bottom - top };
}

/** The visible game-board rect, clipped to the viewport, or the viewport when
 *  no board is mounted. Arrows route inside this rect so a bow never leaves the
 *  board (or the screen) even where the board itself is clipped. */
export function useArrowBounds(enabled: boolean): RectLike | undefined {
  const [bounds, setBounds] = useState<RectLike | undefined>(() => (
    enabled ? measureArrowBounds(findBoard()) : undefined
  ));
  useLayoutEffect(() => {
    if (!enabled) {
      setBounds(undefined);
      return;
    }
    let observedBoard: HTMLElement | null = null;
    let observer: ResizeObserver | null = null;
    const update = () => {
      const board = findBoard();
      if (board !== observedBoard) {
        if (observer && observedBoard) observer.unobserve(observedBoard);
        observedBoard = board;
        if (observer && board) observer.observe(board);
      }
      const next = measureArrowBounds(board);
      setBounds((previous) => (
        previous
        && Math.abs(previous.left - next.left) <= 0.5
        && Math.abs(previous.top - next.top) <= 0.5
        && Math.abs(previous.width - next.width) <= 0.5
        && Math.abs(previous.height - next.height) <= 0.5
          ? previous
          : next
      ));
    };
    observer = typeof ResizeObserver !== "undefined" ? new ResizeObserver(update) : null;
    const stopViewport = observeViewportSize(update);
    return () => {
      observer?.disconnect();
      stopViewport();
    };
  }, [enabled]);
  return bounds;
}
