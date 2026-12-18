import { type RefObject, useLayoutEffect, useRef } from "react";

import { CONTROL_MOTION_EASING, controlMotionMs, easeControlMotion } from "../../animation/controlMotion.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";

interface Box { x: number; y: number; w: number; h: number }
/** One place in the panel, and what it last showed there. */
interface Shown { face: string; box: Box; copy: HTMLElement; move?: { from: Box; animation: Animation } }

/**
 * In the panel's own pixels, which the rail's scale and any running transform leave alone, and up from its bottom edge,
 * which stays put when offers make the panel taller.
 */
const boxOf = (el: HTMLElement, panel: HTMLElement): Box =>
  ({ x: el.offsetLeft, y: el.offsetTop - panel.clientHeight, w: el.offsetWidth, h: el.offsetHeight });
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
function slide(el: HTMLElement, at: Box, from: Box, to: Box, duration: number, fade = false): Animation {
  const boxes = Array.from({ length: FRAMES + 1 }, (_, i) => mixed(from, to, easeControlMotion(i / FRAMES)));
  const timing = { duration, easing: "linear", fill: fade ? "forwards" as const : "none" as const };
  const label = el.querySelector<HTMLElement>("[data-corner-label]")?.animate(
    boxes.map((box) => ({ transform: `scale(${at.w / box.w}, ${at.h / box.h})` })), timing);
  const move = el.animate(boxes.map((box, i) => ({
    transformOrigin: "0 0",
    transform: `translate(${box.x - at.x}px, ${box.y - at.y}px) scale(${box.w / at.w}, ${box.h / at.h})`,
    // The old words are gone by half time, before the new ones begin to show (see `reveal`): never two at once.
    ...(fade ? { opacity: i * 2 >= FRAMES ? 0 : 1 - easeControlMotion((i * 2) / FRAMES) } : {}),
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
function paintedBox({ box, move }: Shown): Box {
  const done = move?.animation.effect?.getComputedTiming().progress;
  return move && done != null ? mixed(move.from, box, easeControlMotion(done)) : box;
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
  const width = useRef(0);

  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;
    const before = shown.current;
    const elements = Array.from(panel.querySelectorAll<HTMLElement>("[data-corner-slot]"));
    const now = new Map(elements.map((el) => [el.dataset.cornerSlot!, el]));
    const changed = before.size !== now.size
      || elements.some((el) => before.get(el.dataset.cornerSlot!)?.face !== el.dataset.cornerFace);
    if (!changed) {
      // The same buttons, perhaps drawn anew (the attention glow, the board's size): the next change starts from these.
      for (const [slot, el] of now) Object.assign(before.get(slot)!, { box: boxOf(el, panel), copy: pictureOf(el) });
      width.current = panel.offsetWidth;
      return;
    }

    // The first buttons just appear, and so do the next ones after the screen changed size: the old places are gone.
    const settled = before.size > 0 && width.current === panel.offsetWidth;
    width.current = panel.offsetWidth;
    const duration = settled && typeof panel.animate === "function" ? controlMotionMs(pace) : 0;
    const after = new Map<string, Shown>();
    const pictures: { copy: HTMLElement; at: Box; from: Box; to: Box }[] = [];
    for (const [slot, el] of now) {
      const was = before.get(slot);
      const box = boxOf(el, panel);
      const next: Shown = { face: el.dataset.cornerFace ?? "", box, copy: pictureOf(el) };
      after.set(slot, next);
      unreveal(el);
      if (!duration) {
        stop(was?.move);
        continue;
      }
      if (!was) {
        // A new button shows in the second half, after anything that left has faded out.
        el.animate([{ opacity: 0, transform: "scaleX(.8)" }, { opacity: 0, transform: "scaleX(.9)", offset: 0.5 }, { opacity: 1, transform: "none" }],
          { duration, easing: CONTROL_MOTION_EASING });
        continue;
      }
      const from = paintedBox(was);
      stop(was.move);
      if (was.face !== next.face) {
        pictures.push({ copy: was.copy, at: was.box, from, to: box });
        // Only new words wait for the old ones to go; the same words in a new colour stay readable throughout.
        if (was.copy.textContent !== next.copy.textContent) reveal(el, duration);
      }
      if (!same(from, box)) {
        next.move = { from, animation: slide(el, box, from, box, duration) };
      }
    }
    if (duration) {
      for (const [slot, was] of before) if (!now.has(slot)) pictures.push({ copy: was.copy, at: was.box, from: paintedBox(was), to: was.box });
    }
    shown.current = after;
    if (pictures.length === 0) return;

    const layer = document.createElement("div");
    layer.className = "corner-action-fading";
    layer.setAttribute("aria-hidden", "true");
    layer.inert = true;
    for (const { copy, at } of pictures) {
      Object.assign(copy.style, { position: "absolute", left: `${at.x}px`, top: `calc(100% + ${at.y}px)`, width: `${at.w}px`, height: `${at.h}px`, margin: "0" });
      layer.append(copy);
    }
    panel.append(layer);
    const fades = pictures.map(({ copy, at, from, to }) => slide(copy, at, from, to, duration, true));
    const clear = () => layer.remove();
    void Promise.all(fades.map((fade) => fade.finished)).then(clear, clear);
  });

  useLayoutEffect(() => {
    const places = shown.current;
    return () => places.clear();
  }, []);
}
