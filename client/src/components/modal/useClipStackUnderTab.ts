import { useLayoutEffect } from "react";
import type { RefObject } from "react";

/** How often the clip is checked again while it applies. The board's own scroll is followed at once;
 * this catches what moves without one: the tab's entrance, a menu hiding the tab (`data-peek-yields`),
 * a prompt moving the stack, the connection banner moving the tab. Each check reads two boxes and
 * writes only a changed clip. */
const RECHECK_MS = 250;

/** The open stack in its own left column scrolls with the board, while a moved-aside dialog's restore
 * tab stays fixed beside the Game Menu (`PEEK_RESTORE_TAB`). Scrolled, the stack would pass under the
 * tab, and a touch meant for a stack card would restore the dialog. So while the board is scrolled the
 * stack is cut off at the tab's foot, as content passes under a fixed header, and a clipped part takes
 * no touch. Unscrolled, nothing is clipped: the stack keeps the spot it has without a tab. */
export function useClipStackUnderTab(tabRef: RefObject<HTMLElement | null>, active: boolean): void {
  useLayoutEffect(() => {
    if (!active) return;
    let clipped: HTMLElement | null = null;
    let applied = "";
    const release = () => {
      clipped?.style.removeProperty("clip-path");
      clipped = null;
      applied = "";
    };
    const update = () => {
      const panel = document.querySelector<HTMLElement>("[data-stack-left-column]");
      if (panel !== clipped) release();
      // The tab as it is now: it can be drawn afresh (a card preview opening re-renders it).
      const tab = tabRef.current;
      if (!panel || !tab?.isConnected) {
        release();
        return;
      }
      const scrolled = panel.closest<HTMLElement>("[data-board-scrollport]")?.scrollTop ?? 0;
      const box = panel.getBoundingClientRect();
      const foot = tab.getBoundingClientRect();
      // A tab hidden while a menu is open (`data-peek-yields`) covers nothing.
      const over = getComputedStyle(tab).visibility !== "hidden" && foot.right > box.left && foot.left < box.right;
      const cut = scrolled > 0 && over ? Math.ceil(foot.bottom - box.top) : 0;
      if (cut <= 0) {
        release();
        return;
      }
      // The top only: the panel's shadow still shows at its sides and foot.
      const clip = `inset(${cut}px -100vw -100vh)`;
      if (clip === applied) return;
      panel.style.setProperty("clip-path", clip);
      clipped = panel;
      applied = clip;
    };
    // Only the board's own scroll moves the stack.
    const onScroll = (event: Event) => {
      if (event.target instanceof Element && event.target.matches("[data-board-scrollport]")) update();
    };
    update();
    const recheck = window.setInterval(update, RECHECK_MS);
    // Scroll does not bubble: listen in the capture phase for the board's scrollport.
    document.addEventListener("scroll", onScroll, { capture: true, passive: true });
    window.addEventListener("resize", update);
    // A stack that opens, collapses or docks is followed at once. Not every style change: the stack's
    // cards animate.
    const observer = new MutationObserver(update);
    const dock = document.querySelector("[data-stack-dock]");
    if (dock) observer.observe(dock, { subtree: true, childList: true, attributes: true, attributeFilter: ["data-stack-left-column"] });
    return () => {
      window.clearInterval(recheck);
      document.removeEventListener("scroll", onScroll, { capture: true });
      window.removeEventListener("resize", update);
      observer.disconnect();
      release();
    };
  }, [active, tabRef]);
}
