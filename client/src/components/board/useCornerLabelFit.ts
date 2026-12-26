import { type RefObject, useLayoutEffect, useRef } from "react";

/** The smallest a corner label is drawn: the same floor as the slim bar's step names. */
export const CORNER_LABEL_FLOOR_PX = 10;
/** Line height for a label that still needs two lines at the floor, so both fit in a 24px row. */
const WRAPPED_LINE_HEIGHT = "1.05";

const fitKey = (button: HTMLElement, panelWidth: number) => `${button.textContent ?? ""}|${panelWidth}`;

type FitOverflow = { x: boolean; y: boolean };
const FITS: FitOverflow = { x: false, y: false };

/**
 * What the rendered label paints outside its button, after wrapping: every word's line boxes, the label's own box
 * and any glyph in it, against the button's border box (the same box the word-containment checks measure). Painted
 * rects carry the corner's zoom, so both sides come from the same frame.
 */
function renderedOverflow(button: HTMLElement, label: HTMLElement): FitOverflow {
  const box = button.getBoundingClientRect();
  const tolerance = 0.5;
  let x = false;
  let y = false;
  const check = (rect: DOMRect) => {
    if (rect.width <= 0 || rect.height <= 0) return;
    if (rect.left < box.left - tolerance || rect.right > box.right + tolerance) x = true;
    if (rect.top < box.top - tolerance || rect.bottom > box.bottom + tolerance) y = true;
  };
  check(label.getBoundingClientRect());
  const walker = document.createTreeWalker(label, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const text = node.textContent ?? "";
    const words = /\S+/g;
    for (let match = words.exec(text); match !== null; match = words.exec(text)) {
      const range = document.createRange();
      range.setStart(node, match.index);
      range.setEnd(node, match.index + match[0].length);
      for (const rect of Array.from(range.getClientRects())) check(rect);
    }
  }
  for (const glyph of Array.from(label.querySelectorAll("svg, img"))) check(glyph.getBoundingClientRect());
  return { x, y };
}

/** The label's whole width on one line: an offer's label may shrink in its row (min-width 0), so for the reading it is laid out at its own size, then handed back. */
function oneLineWidth(label: HTMLElement): number {
  const saved = label.getAttribute("style");
  label.style.cssText += ";white-space:nowrap;max-width:none;width:max-content;min-width:max-content;flex:none";
  const { width } = label.getBoundingClientRect();
  if (saved === null) label.removeAttribute("style");
  else label.setAttribute("style", saved);
  return width;
}

/**
 * Fits one corner button's label to its slot at the panel's row heights. A label that fits on one line keeps the
 * panel's own size. One that does not is drawn smaller, to the size at which it fits, but never under
 * CORNER_LABEL_FLOOR_PX; one that still does not fit at the floor wraps with a tight line height and is measured as
 * rendered, because the words can still overflow the button's box. Returns whether the rendered label spills out
 * sideways or vertically; the caller grows the row or button for it. The label and the button's width are the only
 * inputs, so measuring again gives the same answer and nothing can loop.
 */
function fitLabel(button: HTMLElement, panelWidth: number): FitOverflow {
  const label = button.querySelector<HTMLElement>("[data-corner-label]");
  if (!label) return FITS;
  button.style.fontSize = "";
  button.style.lineHeight = "";
  button.style.height = "";
  const style = getComputedStyle(button);
  const base = Number.parseFloat(style.fontSize);
  // Fractional widths: a whole-pixel scrollWidth reads a label a fraction too wide as fitting, and it then wraps.
  const px = (value: string) => Number.parseFloat(value) || 0;
  // Rects carry the corner's zoom; the computed padding and border do not, so they are scaled to match.
  const drawn = () => button.getBoundingClientRect().width;
  const outer = drawn();
  // The used width (border box, unzoomed, fractional) against the drawn one.
  const used = style.boxSizing === "border-box" ? px(style.width) : px(style.width) + px(style.paddingLeft) + px(style.paddingRight) + px(style.borderLeftWidth) + px(style.borderRightWidth);
  const zoom = used > 0 ? outer / used : 1;
  const edges = zoom * (px(style.paddingLeft) + px(style.paddingRight) + px(style.borderLeftWidth) + px(style.borderRightWidth));
  const room = outer - edges;
  const need = oneLineWidth(label);
  button.dataset.cornerFit = fitKey(button, panelWidth);
  delete button.dataset.cornerFitPx;
  delete button.dataset.cornerFitWrap;
  if (!(base > 0) || room <= 0 || need <= room + 0.01) return FITS;
  const fitting = (base * room) / need;
  // Quarter pixels, rounded down. Text does not scale evenly with its size, so each size is read back, and one that is
  // still a hair too wide for its slot goes a quarter pixel further.
  let size = Math.max(CORNER_LABEL_FLOOR_PX, Math.floor(fitting * 4) / 4);
  button.style.fontSize = `${size}px`;
  let fits = oneLineWidth(label) <= drawn() - edges + 0.01;
  while (!fits && size > CORNER_LABEL_FLOOR_PX) {
    size = Math.max(CORNER_LABEL_FLOOR_PX, size - 0.25);
    button.style.fontSize = `${size}px`;
    fits = oneLineWidth(label) <= drawn() - edges + 0.01;
  }
  button.dataset.cornerFitPx = String(size);
  if (fits) return FITS;
  button.style.lineHeight = WRAPPED_LINE_HEIGHT;
  button.dataset.cornerFitWrap = "";
  return renderedOverflow(button, label);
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
  button.style.height = "";
  delete button.dataset.cornerFit;
  delete button.dataset.cornerFitPx;
  delete button.dataset.cornerFitWrap;
}

/** Hands the whole panel back to main's labels and row sizes, including any secondary row that was stacked. */
function clearPanelFit(panel: HTMLElement): void {
  for (const button of liveButtons(panel)) if (button.dataset.cornerFit !== undefined) clearFit(button);
  for (const secondary of Array.from(panel.querySelectorAll<HTMLElement>(".corner-action-secondary"))) delete secondary.dataset.cornerFitStack;
}

const rowButtons = (secondary: HTMLElement) =>
  Array.from(secondary.querySelectorAll<HTMLElement>("button:not(.corner-action-fading *)"));

/** A stacked row stays stacked until the panel width or the label that needed it changes. */
function stackStays(secondary: HTMLElement, width: number, key: string): boolean {
  const separator = key.indexOf("|");
  if (separator < 0 || Number(key.slice(0, separator)) !== width) return false;
  const recorded = key.slice(separator + 1).split("\u0000");
  if (recorded.length === 0) return false;
  const live = new Set(rowButtons(secondary).map((button) => button.textContent ?? ""));
  return recorded.every((text) => live.has(text));
}

/**
 * Fits one `.corner-action-secondary` row. Its buttons share the width: fitting gives the End turn button its own
 * label's width first, then the row-mates fit what is left. A label that still spills out of its button at the
 * floor cannot be fixed by shrinking its sibling alone, so the row stacks its buttons one per line (the
 * `data-corner-fit-stack` rule in index.css) and fits them again at full width. The row stays stacked until the
 * panel width or the label that needed it changes.
 */
function fitSecondaryRow(secondary: HTMLElement, width: number): void {
  const stacked = secondary.dataset.cornerFitStack;
  if (stacked !== undefined && !stackStays(secondary, width, stacked)) delete secondary.dataset.cornerFitStack;
  const live = rowButtons(secondary).filter((button) => button.isConnected);
  // End turn sizes to its own label, so it is fitted before the buttons whose room depends on its width.
  const buttons = [
    ...live.filter((button) => button.classList.contains("corner-action-turn")),
    ...live.filter((button) => !button.classList.contains("corner-action-turn")),
  ];
  if (secondary.dataset.cornerFitStack !== undefined) {
    for (const button of buttons) fitLabel(button, width);
    return;
  }
  const offending: HTMLElement[] = [];
  for (const button of buttons) {
    const overflow = fitLabel(button, width);
    if (overflow.x || overflow.y) offending.push(button);
  }
  if (offending.length === 0) return;
  secondary.dataset.cornerFitStack = `${width}|${offending.map((button) => button.textContent ?? "").join("\u0000")}`;
  for (const button of buttons) fitLabel(button, width);
}

/**
 * Fits the given buttons (fitLabel). Every live button of a `.corner-action-secondary` row the changed buttons
 * belong to is fitted in one pass, so an End turn label that changes its own width cannot leave its row-mate
 * painted at the old width for a frame. A button outside that row that still spills out vertically at the floor
 * grows to its label's height instead of clipping it.
 */
function fitInOrder(buttons: HTMLElement[], width: number): void {
  const rows = new Set<HTMLElement>();
  const handled = new Set<HTMLElement>();
  for (const button of buttons) {
    if (!button.isConnected) continue;
    const secondary = button.closest<HTMLElement>(".corner-action-secondary");
    if (secondary) {
      if (!rows.has(secondary)) {
        rows.add(secondary);
        fitSecondaryRow(secondary, width);
        for (const mate of rowButtons(secondary)) handled.add(mate);
      }
      continue;
    }
    if (handled.has(button)) continue;
    handled.add(button);
    const overflow = fitLabel(button, width);
    if (overflow.x || overflow.y) button.style.height = "auto";
  }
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
      clearPanelFit(panel);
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
        clearPanelFit(panel);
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
