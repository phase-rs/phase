import { useLayoutEffect, useState } from "react";

export interface DockRoom {
  /** How tall the host may be: down to the bottom of the box it has to stay inside. */
  height: number;
  /** The width the host's scrollbar takes beside its content (0 for an overlay scrollbar). */
  scrollbar: number;
}

/**
 * The room left for `host`'s first child above the bottom of the element
 * `boundSelector` finds on the same board column, or null while the child fits
 * (or either is missing). The answer depends only on where the host starts, how
 * tall the child is and where the bound ends, none of which the caller's scroll
 * styling changes, so applying it cannot flip it back.
 *
 * Read before paint, and again when `key` changes or the child, the bound, the
 * host's parent (which moves the host) or the board resizes.
 */
export function useDockRoom(host: HTMLElement | null, boundSelector: string, key?: unknown): DockRoom | null {
  const [room, setRoom] = useState<DockRoom | null>(null);

  useLayoutEffect(() => {
    if (!host) return;
    const board = host.closest("[data-game-board-column]") ?? host.ownerDocument.body;
    let resize: ResizeObserver | null = null;
    let watched: (Element | null)[] = [];
    const read = () => {
      const bound = board.querySelector(boundSelector);
      const child = host.firstElementChild;
      const targets = [child, bound, host.parentElement, board];
      if (resize && targets.some((target, index) => target !== watched[index])) {
        resize.disconnect();
        for (const target of targets) if (target) resize.observe(target);
      }
      watched = targets;
      const height = bound && child
        ? Math.floor(bound.getBoundingClientRect().bottom - host.getBoundingClientRect().top)
        : 0;
      const bounded = child != null && height > 0 && child.getBoundingClientRect().height > height;
      const scrollbar = bounded ? host.offsetWidth - host.clientWidth : 0;
      setRoom((prev) => {
        if (!bounded) return null;
        return prev && prev.height === height && prev.scrollbar === scrollbar ? prev : { height, scrollbar };
      });
    };
    if (typeof ResizeObserver !== "undefined") resize = new ResizeObserver(read);
    read();
    if (resize) for (const target of watched) if (target) resize.observe(target);
    const swap = new MutationObserver(read);
    swap.observe(host, { childList: true });
    return () => {
      resize?.disconnect();
      swap.disconnect();
    };
  }, [host, boundSelector, key]);

  // The scrollbar only exists once the caller has applied the bound, so read its width then.
  useLayoutEffect(() => {
    if (!host || !room) return;
    const scrollbar = host.offsetWidth - host.clientWidth;
    if (scrollbar !== room.scrollbar) setRoom({ height: room.height, scrollbar });
  }, [host, room]);

  return host ? room : null;
}
