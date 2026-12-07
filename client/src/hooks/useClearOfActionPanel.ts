import { useLayoutEffect } from "react";

/** Space kept between the element and the action panel. */
const PANEL_GAP_PX = 6;
/** Space kept between the element and the screen's left edge. */
const EDGE_MARGIN_PX = 8;

/**
 * Keeps an element that floats over the board clear of the action panel's
 * right-hand column. Where the two are level and would overlap, as on the
 * narrowest phones, the element moves left, and wraps only when the room left
 * of the panel is narrower than it is. Everywhere else it is untouched.
 */
export function useClearOfActionPanel(element: HTMLElement | null, content: string): void {
  useLayoutEffect(() => {
    if (!element) return;
    const panel = document.querySelector<HTMLElement>("[data-mobile-action-right]");
    if (!panel) return;

    const place = () => {
      element.style.marginLeft = "";
      element.style.width = "";
      element.style.whiteSpace = "";
      const natural = element.getBoundingClientRect();
      const panelBox = panel.getBoundingClientRect();
      const limit = panelBox.left - PANEL_GAP_PX;
      if (natural.bottom <= panelBox.top || natural.top >= panelBox.bottom) return;
      if (natural.right <= limit) return;
      // An ancestor's `zoom` scales screen pixels; styles are written unscaled.
      const scale = element.offsetWidth > 0 ? natural.width / element.offsetWidth : 1;
      const room = limit - EDGE_MARGIN_PX;
      if (room <= 0) return;
      if (natural.width > room) {
        element.style.width = `${room / scale}px`;
        element.style.whiteSpace = "normal";
      }
      const shift = element.getBoundingClientRect().right - limit;
      if (shift > 0) element.style.marginLeft = `${-shift / scale}px`;
    };

    // The element also moves without resizing: the player's plate it hangs from
    // or a board row beside it grows, or either Flex Layout widget is dragged.
    const resizeObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
    const boardColumn = element.closest("[data-player-hud-anchor]")?.parentElement?.parentElement;
    for (const target of [element, element.parentElement, panel, ...Array.from(boardColumn?.children ?? [])]) {
      if (target) resizeObserver?.observe(target);
    }
    const styleObserver = new MutationObserver(place);
    for (const widget of [panel.closest("[data-flex-zone]"), element.closest("[data-flex-zone]")]) {
      if (widget) styleObserver.observe(widget, { attributes: true, attributeFilter: ["style"] });
    }
    window.addEventListener("resize", place);
    place();

    return () => {
      resizeObserver?.disconnect();
      styleObserver.disconnect();
      window.removeEventListener("resize", place);
    };
  }, [element, content]);
}
