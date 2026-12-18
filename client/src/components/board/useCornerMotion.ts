import { type RefObject, useLayoutEffect, useRef } from "react";

import { CONTROL_MOTION_EASING, controlMotionMs, easeControlMotion } from "../../animation/controlMotion.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";

interface Box { x: number; y: number; w: number; h: number }
/** One place in the panel, and what it last showed there. */
interface Shown {
  face: string; box: Box; copy: HTMLElement; visible: boolean; el: HTMLElement;
  move?: { from: Box; animation: Animation };
  /** A new button's fade-in, while it may still be running. */
  enter?: Animation;
}
/** One fading picture, still tracked by its place so a later change can take over from it. */
interface Picture { copy: HTMLElement; fade: Animation; layer: HTMLElement; from: Box; to: Box }

/**
 * In the panel's own pixels, which the rail's scale and any running transform leave alone, and up from its bottom edge,
 * which stays put when offers make the panel taller.
 */
const boxOf = (el: HTMLElement, panel: HTMLElement): Box =>
  ({ x: el.offsetLeft, y: el.offsetTop - panel.clientHeight, w: el.offsetWidth, h: el.offsetHeight });

/**
 * Whether the box lies inside a clipping ancestor's visible content. Both are in whole layout pixels, so a row that a
 * fractional gap leaves one pixel short still counts.
 */
const inside = (content: Box, scroller: HTMLElement, panel: HTMLElement): boolean => {
  const left = scroller.offsetLeft + scroller.clientLeft + scroller.scrollLeft;
  const top = scroller.offsetTop + scroller.clientTop - panel.clientHeight + scroller.scrollTop;
  return content.x >= left - 1 && content.x + content.w <= left + scroller.clientWidth + 1
    && content.y >= top - 1 && content.y + content.h <= top + scroller.clientHeight + 1;
};

/**
 * An element's box where it shows, after every scroll between it and the panel, and whether every clipping ancestor shows
 * all of it. Taken again on each scroll, so a place is where the player last saw it even if its list is gone at the next
 * change.
 */
function placeOf(el: HTMLElement, panel: HTMLElement): { box: Box; visible: boolean } {
  const content = boxOf(el, panel);
  let x = 0;
  let y = 0;
  let visible = true;
  for (let node = el.parentElement; node && node !== panel; node = node.parentElement) {
    x += node.scrollLeft;
    y += node.scrollTop;
    const style = getComputedStyle(node);
    if (style.overflowX === "visible" && style.overflowY === "visible") continue;
    if (!inside(content, node, panel)) visible = false;
  }
  return { box: { ...content, x: content.x - x, y: content.y - y }, visible };
}

const opacityOf = (el: HTMLElement): number => {
  const value = getComputedStyle(el).opacity;
  return value === "" ? 1 : Number(value);
};
const same = (a: Box, b: Box) => a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h;
const mixed = (from: Box, to: Box, t: number): Box => {
  const mix = (a: number, b: number) => a + (b - a) * t;
  return { x: mix(from.x, to.x), y: mix(from.y, to.y), w: mix(from.w, to.w), h: mix(from.h, to.h) };
};
const FRAMES = 10;

/**
 * Draws an element laid out at `at` going from one box to another, turning about its top left corner. Its label gets the
 * inverse scale about its own centre, so the button changes width while the words keep their shape.
 */
function slide(el: HTMLElement, at: Box, from: Box, to: Box, duration: number, fade = false, start = 1): Animation {
  const boxes = Array.from({ length: FRAMES + 1 }, (_, i) => mixed(from, to, easeControlMotion(i / FRAMES)));
  const timing = { duration, easing: "linear", fill: fade ? "forwards" as const : "none" as const };
  const label = el.querySelector<HTMLElement>("[data-corner-label]")?.animate(
    boxes.map((box) => ({ transform: `scale(${at.w / box.w}, ${at.h / box.h})` })), timing);
  const move = el.animate(boxes.map((box, i) => ({
    transformOrigin: "0 0",
    transform: `translate(${box.x - at.x}px, ${box.y - at.y}px) scale(${box.w / at.w}, ${box.h / at.h})`,
    // The old words are gone by half time, before the new ones begin to show (see `reveal`): never two at once.
    ...(fade ? { opacity: i * 2 >= FRAMES ? 0 : start * (1 - easeControlMotion((i * 2) / FRAMES)) } : {}),
  })), timing);
  if (label) labelMoves.set(move, label);
  return move;
}

/** Each move's inverse scale on its label, so stopping the move also stops the label's: no squashed words are left behind. */
const labelMoves = new WeakMap<Animation, Animation>();

/** Stops a place's move and its label's counter-scale together. */
function stop(move: Shown["move"]) {
  if (!move) return;
  move.animation.cancel();
  labelMoves.get(move.animation)?.cancel();
}

/** The second-half fade-in on each label, so a change during it starts the label from what is on screen. */
const reveals = new WeakMap<Element, Animation>();

/** Stops any fade-in still running on an element's labels. */
function unreveal(el: HTMLElement) {
  for (const label of el.querySelectorAll("[data-corner-label]")) reveals.get(label)?.cancel();
}

/**
 * Shows an element's new words in the second half of the movement, once the old words have faded out above them, so the
 * button never shows two labels over each other. The button itself (its colour and size) is there throughout.
 */
function reveal(el: HTMLElement, duration: number) {
  for (const label of el.querySelectorAll("[data-corner-label]")) {
    reveals.set(label, label.animate([{ opacity: 0 }, { opacity: 0, offset: 0.5 }, { opacity: 1 }], { duration, easing: "linear" }));
  }
}

/** Where the place is painted now: part way along if its last move is still running. */
function paintedBox({ box, move }: Pick<Shown, "box" | "move">): Box {
  const done = move?.animation.effect?.getComputedTiming().progress;
  return move && done != null ? mixed(move.from, box, easeControlMotion(done)) : box;
}

/** Where a fading picture is painted now. */
function paintedPicture({ from, to, fade }: Picture): Box {
  const done = fade.effect?.getComputedTiming().progress;
  return done != null ? mixed(from, to, easeControlMotion(done)) : to;
}

/** How far a new button's fade-in has brought it: nothing in its first half, all of it at the end or once it is over. */
function enteredOpacity({ enter }: Shown): number {
  const done = enter?.playState === "running" ? enter.effect?.getComputedTiming().progress : null;
  return done == null ? 1 : Math.max(0, Math.min(1, (done - 0.5) * 2));
}

/** A label's current fade-in, read before it is cancelled. */
function labelOpacity(el: HTMLElement): number {
  const label = el.querySelector<HTMLElement>("[data-corner-label]");
  if (!label) return 1;
  if (label.isConnected) {
    const value = getComputedStyle(label).opacity;
    if (value !== "") return Number(value);
  }
  const done = reveals.get(label)?.effect?.getComputedTiming().progress;
  return done == null ? 1 : Math.max(0, Math.min(1, (done - 0.5) * 2));
}

/**
 * A picture of a button, not a button: nothing that looks for controls (a press, focus, the board's own measuring) finds it.
 * Class names that only tests and controls go by stay behind; the font they set is written out.
 */
function pictureOf(el: HTMLElement): HTMLElement {
  // A disabled button draws its dimmed look from :disabled, so its picture is a disabled button too.
  const disabled = el instanceof HTMLButtonElement && el.disabled;
  const copy = document.createElement(disabled ? "button" : "div");
  if (copy instanceof HTMLButtonElement) { copy.disabled = true; copy.tabIndex = -1; copy.type = "button"; }
  copy.className = el.className.replace(/\bcorner-action-(?:primary|secondary-button|offer|turn)\b/g, "");
  copy.style.fontSize = getComputedStyle(el).fontSize;
  copy.append(...Array.from(el.querySelectorAll("[data-corner-label]"), (label) => label.cloneNode(true)));
  return copy;
}

/**
 * Moves the corner panel from one set of buttons to the next. React commits the new buttons at their final places at once,
 * so a press, the layout and every measurement see only those; over them this plays one short movement of transform and
 * opacity alone, inside the panel's own box:
 * - a place whose words or colour changed keeps a picture of the old button on top, which fades out in the first half;
 *   new words show only in the second half, so two labels are never readable at once;
 * - a place whose box changed starts from where it was painted and slides to where it is;
 * - a new button fades in in the second half, and one that left fades out where it stood in the first.
 * A change during the movement starts from what is on screen.
 *
 * Elements take part by `data-corner-slot` (the place) and `data-corner-face` (what it shows there).
 */
export function useCornerMotion(panelRef: RefObject<HTMLElement | null>): void {
  const pace = usePresentationPace();
  const shown = useRef(new Map<string, Shown>());
  const pictures = useRef(new Map<string, Picture>());
  const width = useRef(0);

  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;
    const before = shown.current;
    const active = pictures.current;
    const dropPicture = (slot: string) => {
      const old = active.get(slot);
      if (!old) return;
      active.delete(slot);
      old.fade.cancel();
      old.copy.remove();
      if (old.layer.childElementCount === 0) old.layer.remove();
    };
    const elements = Array.from(panel.querySelectorAll<HTMLElement>("[data-corner-slot]"));
    const now = new Map(elements.map((el) => [el.dataset.cornerSlot!, el]));
    const changed = before.size !== now.size
      || elements.some((el) => before.get(el.dataset.cornerSlot!)?.face !== el.dataset.cornerFace);
    if (!changed) {
      // The same buttons, perhaps drawn anew (the attention glow, the board's size): the next change starts from these.
      for (const [slot, el] of now) Object.assign(before.get(slot)!, { el, ...placeOf(el, panel), copy: pictureOf(el) });
      width.current = panel.offsetWidth;
      return;
    }

    // The first buttons just appear, and so do the next ones after the screen changed size: the old places are gone.
    const settled = before.size > 0 && width.current === panel.offsetWidth;
    width.current = panel.offsetWidth;
    const duration = settled && typeof panel.animate === "function" ? controlMotionMs(pace) : 0;
    // Without a movement nothing keeps fading: the new buttons simply show.
    if (!duration) for (const slot of [...active.keys()]) dropPicture(slot);
    const after = new Map<string, Shown>();
    const fades: { slot: string; copy: HTMLElement; at: Box; from: Box; to: Box; start: number }[] = [];
    for (const [slot, el] of now) {
      const was = before.get(slot);
      const place = placeOf(el, panel);
      const box = place.box;
      const next: Shown = { face: el.dataset.cornerFace ?? "", ...place, copy: pictureOf(el), el, enter: was?.enter };
      after.set(slot, next);
      if (!duration) {
        stop(was?.move);
        unreveal(el);
        dropPicture(slot);
        continue;
      }
      if (!was) {
        unreveal(el);
        const prev = active.get(slot);
        if (prev) {
          const opacity = opacityOf(prev.copy);
          const cur = paintedPicture(prev);
          const copy = opacity > 0 ? pictureOf(prev.copy) : prev.copy;
          dropPicture(slot);
          if (opacity > 0) fades.push({ slot, copy, at: cur, from: cur, to: cur, start: opacity });
        }
        // A new button shows in the second half, after anything that left has faded out.
        next.enter = el.animate([{ opacity: 0, transform: "scaleX(.8)" }, { opacity: 0, transform: "scaleX(.9)", offset: 0.5 }, { opacity: 1, transform: "none" }],
          { duration, easing: CONTROL_MOTION_EASING });
        continue;
      }
      const from = paintedBox(was);
      stop(was.move);
      if (was.face !== next.face) {
        const prev = active.get(slot);
        const prevOpacity = prev ? opacityOf(prev.copy) : 0;
        const labelFade = labelOpacity(el);
        let copy = was.copy;
        let at = was.box;
        let fadeFrom = from;
        // A button still fading in leaves from the strength it has reached.
        let start = Math.min(enteredOpacity(was), labelFade);
        if (prev) {
          if (prevOpacity > 0) {
            copy = pictureOf(prev.copy);
            at = paintedPicture(prev);
            fadeFrom = at;
            start = prevOpacity;
          } else {
            at = from;
            start = labelFade;
          }
        }
        dropPicture(slot);
        if (was.visible && place.visible && start > 0) fades.push({ slot, copy, at, from: fadeFrom, to: box, start });
        // New words wait for the outgoing ones to go, also when a change takes over a running crossfade. When the outgoing
        // words are the ones coming back (a choice made and undone quickly) or only the colour changes, they stay readable
        // throughout: any fade-in still running on them stops.
        unreveal(el);
        if (copy.textContent !== next.copy.textContent) reveal(el, duration);
      }
      if (!same(from, box)) {
        next.move = { from, animation: slide(el, box, from, box, duration) };
      }
    }
    if (duration) {
      for (const [slot, was] of before) {
        if (now.has(slot)) continue;
        const from = paintedBox(was);
        const prev = active.get(slot);
        if (!prev) {
          // A button that leaves while it is still fading in starts from the strength it has reached.
          const start = Math.min(enteredOpacity(was), labelOpacity(was.el));
          if (was.visible && start > 0) fades.push({ slot, copy: was.copy, at: was.box, from, to: was.box, start });
          continue;
        }
        const prevOpacity = opacityOf(prev.copy);
        const labelFade = labelOpacity(was.el);
        let copy = was.copy;
        let at = from;
        let fadeFrom = from;
        let start = labelFade;
        if (prevOpacity > 0) {
          copy = pictureOf(prev.copy);
          at = paintedPicture(prev);
          fadeFrom = at;
          start = prevOpacity;
        }
        dropPicture(slot);
        if (was.visible && start > 0) fades.push({ slot, copy, at, from: fadeFrom, to: was.box, start });
      }
    }
    shown.current = after;
    if (fades.length === 0) return;

    const layer = document.createElement("div");
    layer.className = "corner-action-fading";
    layer.setAttribute("aria-hidden", "true");
    layer.inert = true;
    for (const { copy, at } of fades) {
      Object.assign(copy.style, { position: "absolute", left: `${at.x}px`, top: `calc(100% + ${at.y}px)`, width: `${at.w}px`, height: `${at.h}px`, margin: "0" });
      layer.append(copy);
    }
    panel.append(layer);
    for (const { slot, copy, at, from, to, start } of fades) {
      const fade = slide(copy, at, from, to, duration, true, start);
      const picture: Picture = { copy, fade, layer, from, to };
      active.set(slot, picture);
      const clear = () => {
        if (active.get(slot) !== picture) return;
        active.delete(slot);
        copy.remove();
        if (layer.childElementCount === 0) layer.remove();
      };
      void fade.finished.then(clear, () => {});
    }
  });

  useLayoutEffect(() => {
    const places = shown.current;
    const active = pictures.current;
    const panel = panelRef.current;
    // Scrolling the offers draws nothing new, so each place is taken again where the scroll left it: the list may be gone
    // by the next change.
    const scrolled = () => {
      if (!panel) return;
      for (const place of shown.current.values()) if (place.el.isConnected) Object.assign(place, placeOf(place.el, panel));
    };
    panel?.addEventListener("scroll", scrolled, { capture: true, passive: true });
    return () => {
      panel?.removeEventListener("scroll", scrolled, { capture: true });
      places.clear();
      for (const picture of active.values()) picture.fade.cancel();
      active.clear();
    };
  }, [panelRef]);
}
