import { type RefObject, useLayoutEffect, useRef } from "react";

/** The smallest a corner label is drawn: the same floor as the slim bar's step names. */
export const CORNER_LABEL_FLOOR_PX = 10;
/** Line height for a label that still needs two lines at the floor, so both fit in a 24px row. */
const WRAPPED_LINE_HEIGHT = "1.05";

const fitKey = (button: HTMLElement, panelWidth: number) => `${button.textContent ?? ""}|${panelWidth}`;

/**
 * Fits one corner button's label to its slot at the panel's fixed row heights. A label that fits on one line keeps
 * the panel's own size. One that does not is drawn smaller, to the size at which it fits, but never under
 * CORNER_LABEL_FLOOR_PX; one that still does not fit at the floor wraps onto two lines with a tight line height.
 * Rows, buttons and the panel keep their sizes, and nothing but the label changes. The result is a pure function of the
 * label, the button's width and the panel's font, so measuring again gives the same answer and nothing can loop.
 */
function fitLabel(button: HTMLElement, panelWidth: number): void {
  const label = button.querySelector<HTMLElement>("[data-corner-label]");
  if (!label) return;
  button.style.fontSize = "";
  button.style.lineHeight = "";
  const style = getComputedStyle(button);
  const base = Number.parseFloat(style.fontSize);
  // Fractional widths: a whole-pixel scrollWidth reads a label a fraction too wide as fitting, and it then wraps.
  const px = (value: string) => Number.parseFloat(value) || 0;
  // Rects carry the corner's zoom; the computed padding and border do not, so they are scaled to match.
  const outer = button.getBoundingClientRect().width;
  // The used width (border box, unzoomed, fractional) against the drawn one.
  const used = style.boxSizing === "border-box" ? px(style.width) : px(style.width) + px(style.paddingLeft) + px(style.paddingRight) + px(style.borderLeftWidth) + px(style.borderRightWidth);
  const zoom = used > 0 ? outer / used : 1;
  const room = outer - zoom * (px(style.paddingLeft) + px(style.paddingRight) + px(style.borderLeftWidth) + px(style.borderRightWidth));
  // The label's whole width on one line: an offer's label may shrink in its row (min-width 0), so for the reading it
  // is laid out at its own size, then handed back.
  const saved = label.getAttribute("style");
  label.style.cssText += ";white-space:nowrap;max-width:none;width:max-content;min-width:max-content;flex:none";
  const need = label.getBoundingClientRect().width;
  if (saved === null) label.removeAttribute("style");
  else label.setAttribute("style", saved);
  button.dataset.cornerFit = fitKey(button, panelWidth);
  delete button.dataset.cornerFitPx;
  delete button.dataset.cornerFitWrap;
  if (!(base > 0) || room <= 0 || need <= room + 0.01) return;
  const fitting = (base * room) / need;
  // Quarter pixels, rounded down, so the label is never drawn a hair too wide for its slot.
  const size = Math.max(CORNER_LABEL_FLOOR_PX, Math.floor(fitting * 4) / 4);
  button.style.fontSize = `${size}px`;
  button.dataset.cornerFitPx = String(size);
  if (fitting < CORNER_LABEL_FLOOR_PX) {
    button.style.lineHeight = WRAPPED_LINE_HEIGHT;
    button.dataset.cornerFitWrap = "";
  }
}

/**
 * The offers are rows of equal standing, so they share one label size: the smallest any of them needs, and the tight
 * line height if any of them wraps. Without it a list of two Licids alternates large and small names.
 */
function evenOffers(panel: HTMLElement): void {
  const offers = Array.from(panel.querySelectorAll<HTMLElement>(".corner-action-offers > button:not(.corner-action-fading *)"));
  const sizes = offers.map((button) => button.dataset.cornerFitPx).filter((size): size is string => size !== undefined).map(Number);
  if (sizes.length === 0) return;
  const size = `${Math.min(...sizes)}px`;
  const wraps = offers.some((button) => button.dataset.cornerFitWrap !== undefined);
  for (const button of offers) {
    button.style.fontSize = size;
    button.style.lineHeight = wraps ? WRAPPED_LINE_HEIGHT : "";
  }
}

/** The panel's live buttons: not the pictures of the last ones fading out over them (useCornerMotion). */
const liveButtons = (panel: HTMLElement) =>
  Array.from(panel.querySelectorAll<HTMLElement>("button:not(.corner-action-fading *)"));

/** Hands the button back to main's label size. */
function clearFit(button: HTMLElement): void {
  button.style.fontSize = "";
  button.style.lineHeight = "";
  delete button.dataset.cornerFit;
  delete button.dataset.cornerFitPx;
  delete button.dataset.cornerFitWrap;
}

/**
 * Fits the given buttons (fitLabel), then adds every other live button beside them in the same
 * `.corner-action-secondary` row. The End turn button sizes to its own label, so refitting it changes the width its
 * row-mate has to fit into; fitting the row in one pass keeps the row-mate from being painted at the old width for a
 * frame. The End turn button goes first, since the room its row-mates fit into depends on its new width.
 */
function fitInOrder(buttons: HTMLElement[], width: number): void {
  const row = new Set<HTMLElement>(buttons);
  for (const button of buttons) {
    const secondary = button.closest<HTMLElement>(".corner-action-secondary");
    if (!secondary) continue;
    for (const mate of Array.from(secondary.querySelectorAll<HTMLElement>("button:not(.corner-action-fading *)"))) {
      if (mate.isConnected) row.add(mate);
    }
  }
  const turn = [...row].filter((button) => button.classList.contains("corner-action-turn"));
  const rest = [...row].filter((button) => !button.classList.contains("corner-action-turn"));
  for (const button of [...turn, ...rest]) if (button.isConnected) fitLabel(button, width);
}

/**
 * Fits each label of the small corner panel beside the slim bar to its button (fitLabel). Each label is measured once
 * per text and panel width; a font that changes after it was measured (a late web font, the player's own font) is
 * caught by its new size and measured again. Elsewhere (phones, the tight rail) the panel keeps main's labels.
 */
export function useCornerLabelFit(panelRef: RefObject<HTMLElement | null>): void {
  const observer = useRef<ResizeObserver | null>(null);
  const watched = useRef(new Set<Element>());

  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;
    if (!panel.closest("[data-slim-corner]")) {
      for (const button of liveButtons(panel)) if (button.dataset.cornerFit !== undefined) clearFit(button);
      return;
    }
    for (const label of watched.current) if (!label.isConnected) {
      observer.current?.unobserve(label);
      watched.current.delete(label);
    }
    const width = panel.clientWidth;
    const unfit: HTMLElement[] = [];
    for (const button of liveButtons(panel)) {
      if (button.dataset.cornerFit !== fitKey(button, width)) unfit.push(button);
      const label = button.querySelector("[data-corner-label]");
      if (label && observer.current && !watched.current.has(label)) {
        observer.current.observe(label);
        watched.current.add(label);
      }
    }
    fitInOrder(unfit, width);
    evenOffers(panel);
  });

  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!panel || typeof ResizeObserver === "undefined") return;
    // A label whose size changed without a new text (its font) or a panel of a new width is measured again, on the
    // next frame: resizing what is observed from inside the observer would be a resize loop.
    const pending = new Set<HTMLElement>();
    let frame = 0;
    const refit = () => {
      frame = 0;
      if (!panel.closest("[data-slim-corner]")) {
        pending.clear();
        for (const button of liveButtons(panel)) if (button.dataset.cornerFit !== undefined) clearFit(button);
        return;
      }
      const width = panel.clientWidth;
      fitInOrder(Array.from(pending).filter((button) => button.isConnected), width);
      pending.clear();
      evenOffers(panel);
    };
    const resized = new ResizeObserver((entries) => {
      // Out of the slim corner (a game turned stacked) the next frame hands any fitted button back (refit).
      if (!panel.closest("[data-slim-corner]")) {
        if (!frame && panel.querySelector("button[data-corner-fit]")) frame = requestAnimationFrame(refit);
        return;
      }
      for (const entry of entries) {
        if (entry.target === panel) liveButtons(panel).forEach((button) => pending.add(button));
        else {
          const button = entry.target.closest<HTMLElement>("button");
          if (button && panel.contains(button) && !button.closest(".corner-action-fading")) pending.add(button);
        }
      }
      if (pending.size > 0 && !frame) frame = requestAnimationFrame(refit);
    });
    resized.observe(panel);
    observer.current = resized;
    watched.current = new Set();
    for (const label of panel.querySelectorAll("[data-corner-label]")) {
      resized.observe(label);
      watched.current.add(label);
    }
    return () => {
      cancelAnimationFrame(frame);
      resized.disconnect();
      observer.current = null;
    };
  }, [panelRef]);
}
