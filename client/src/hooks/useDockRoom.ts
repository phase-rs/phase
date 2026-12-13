import { useLayoutEffect, useState } from "react";

export interface DockRoom {
  /** How tall the host may be: down to the bottom of the box it has to stay inside. */
  height: number;
  /** The width the host's scrollbar takes beside its content (0 for an overlay scrollbar). */
  scrollbar: number;
  /** Whether some of the content is still below what the host shows. */
  more: boolean;
}

/**
 * The room left for `host`'s first child above the bottom of the element
 * `boundSelector` finds on the same board column, or null while the child fits
 * (or either is missing). Whether it is bounded depends only on where the host starts, how
 * tall the child is and where the bound ends, none of which the caller's scroll
 * styling changes, so applying it cannot flip it back.
 *
 * Read before paint, and again when `key` changes or the host, the child, the
 * bound, the host's parent (which moves the host) or the board resizes. Applying
 * the bound resizes the host, and that read picks up its scrollbar's width.
 */
export function useDockRoom(host: HTMLElement | null, boundSelector: string, key?: unknown): DockRoom | null {
  const [room, setRoom] = useState<DockRoom | null>(null);

  useLayoutEffect(() => {
    if (!host) {
      // A new host starts from its own measurement, not the last one's.
      setRoom(null);
      return;
    }
    // Another seat's dock is drawn in the same host: it opens at its top.
    host.scrollTop = 0;
    const board = host.closest("[data-game-board-column]") ?? host.ownerDocument.body;
    let resize: ResizeObserver | null = null;
    let watched: (Element | null)[] = [];
    const read = () => {
      const bound = board.querySelector(boundSelector);
      const child = host.firstElementChild;
      const targets = [host, child, bound, host.parentElement, board];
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
      const more = bounded && host.scrollTop + host.clientHeight < host.scrollHeight - 1;
      setRoom((prev) => {
        if (!bounded) return null;
        return prev && prev.height === height && prev.scrollbar === scrollbar && prev.more === more
          ? prev
          : { height, scrollbar, more };
      });
    };
    host.addEventListener("scroll", read, { passive: true });
    if (typeof ResizeObserver !== "undefined") resize = new ResizeObserver(read);
    read();
    if (resize) for (const target of watched) if (target) resize.observe(target);
    const swap = new MutationObserver(read);
    swap.observe(host, { childList: true });
    return () => {
      host.removeEventListener("scroll", read);
      resize?.disconnect();
      swap.disconnect();
    };
  }, [host, boundSelector, key]);

  return host ? room : null;
}
