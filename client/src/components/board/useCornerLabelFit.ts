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
  const room = button.clientWidth - Number.parseFloat(style.paddingLeft) - Number.parseFloat(style.paddingRight);
  label.style.whiteSpace = "nowrap";
  const need = label.scrollWidth;
  label.style.whiteSpace = "";
  button.dataset.cornerFit = fitKey(button, panelWidth);
  if (!(base > 0) || room <= 0 || need <= room + 0.5) return;
  const fitting = (base * room) / need;
  // Quarter pixels, rounded down, so the label is never drawn a hair too wide for its slot.
  button.style.fontSize = `${Math.max(CORNER_LABEL_FLOOR_PX, Math.floor(fitting * 4) / 4)}px`;
  if (fitting < CORNER_LABEL_FLOOR_PX) button.style.lineHeight = WRAPPED_LINE_HEIGHT;
}

/** The panel's live buttons: not the pictures of the last ones fading out over them (useCornerMotion). */
const liveButtons = (panel: HTMLElement) =>
  Array.from(panel.querySelectorAll<HTMLElement>("button:not(.corner-action-fading *)"));

/**
 * Fits each label of the small corner panel beside the slim bar to its button (fitLabel). Each label is measured once
 * per text and panel width; a font that changes after it was measured (a late web font, the player's own font) is
 * caught by its new size and measured again. Elsewhere (phones, the tight rail) the panel keeps main's labels.
 */
export function useCornerLabelFit(panelRef: RefObject<HTMLElement | null>): void {
  const observer = useRef<ResizeObserver | null>(null);
  const watched = useRef(new WeakSet<Element>());

  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!panel || !panel.closest("[data-slim-corner]")) return;
    const width = panel.clientWidth;
    for (const button of liveButtons(panel)) {
      if (button.dataset.cornerFit !== fitKey(button, width)) fitLabel(button, width);
      const label = button.querySelector("[data-corner-label]");
      if (label && observer.current && !watched.current.has(label)) {
        observer.current.observe(label);
        watched.current.add(label);
      }
    }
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
      const width = panel.clientWidth;
      for (const button of pending) if (button.isConnected) fitLabel(button, width);
      pending.clear();
    };
    const resized = new ResizeObserver((entries) => {
      if (!panel.closest("[data-slim-corner]")) return;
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
    watched.current = new WeakSet();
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
