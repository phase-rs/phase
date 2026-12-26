import { type RefObject, useInsertionEffect, useLayoutEffect, useRef } from "react";

import { controlMotionMs, easeControlMotion } from "../../animation/controlMotion.ts";
import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";

interface Box { x: number; y: number; w: number; h: number }
/** One place in the panel, and what it last showed there. */
interface Shown {
  face: string; box: Box; copy: HTMLElement; visible: boolean; el: HTMLElement;
  scroller: HTMLElement | null; scrollerBox: Box | null;
  move?: { from: Box; animation: Animation };
  /** A new button's fade-in, while it may still be running. */
  enter?: Animation;
}
/** One fading picture, still tracked by its place so a later change can take over from it. */
interface Picture {
  copy: HTMLElement; fade: Animation; layer: HTMLElement; from: Box; to: Box;
  /** The offers list the picture's row was in, when the picture is drawn over the panel and so cannot follow its scroll. */
  list: HTMLElement | null; listTop: number;
}
/** One fading picture to append to a layer: the panel itself or the scroller that holds its row. */
interface Fade {
  slot: string; copy: HTMLElement; at: Box; from: Box; to: Box; start: number;
  host: HTMLElement; topDown: boolean; list: HTMLElement | null;
  gentle?: boolean;
}

/** An element's offset from the panel's padding edge, through its offset parents. */
function panelOffset(el: HTMLElement, panel: HTMLElement): { x: number; y: number } {
  let x = 0;
  let y = 0;
  for (let node: HTMLElement | null = el; node && node !== panel; node = node.offsetParent as HTMLElement | null) {
    x += node.offsetLeft;
    y += node.offsetTop;
    const parent = node.offsetParent as HTMLElement | null;
    if (parent && parent !== panel) {
      x += parent.clientLeft;
      y += parent.clientTop;
    }
  }
  return { x, y };
}

/**
 * In the panel's own pixels, which the rail's scale and any running transform leave alone, and up from its bottom edge,
 * which stays put when offers make the panel taller.
 */
const boxOf = (el: HTMLElement, panel: HTMLElement): Box => {
  const { x, y } = panelOffset(el, panel);
  return { x, y: y - panel.clientHeight, w: el.offsetWidth, h: el.offsetHeight };
};

/**
 * Whether the box lies inside a clipping ancestor's visible content. Both are in whole layout pixels, so a row that a
 * fractional gap leaves one pixel short still counts.
 */
const inside = (content: Box, scroller: HTMLElement, panel: HTMLElement): boolean => {
  const origin = panelOffset(scroller, panel);
  const left = origin.x + scroller.clientLeft + scroller.scrollLeft;
  const top = origin.y + scroller.clientTop - panel.clientHeight + scroller.scrollTop;
  return content.x >= left - 1 && content.x + content.w <= left + scroller.clientWidth + 1
    && content.y >= top - 1 && content.y + content.h <= top + scroller.clientHeight + 1;
};

/**
 * An element's box where it shows, after every scroll between it and the panel, and whether every clipping ancestor shows
 * all of it. Taken again on each scroll, so a place is where the player last saw it even if its list is gone at the next
 * change.
 */
function placeOf(el: HTMLElement, panel: HTMLElement): {
  box: Box; visible: boolean; scroller: HTMLElement | null; scrollerBox: Box | null;
} {
  const content = boxOf(el, panel);
  let x = 0;
  let y = 0;
  let visible = true;
  let scroller: HTMLElement | null = null;
  for (let node = el.parentElement; node && node !== panel; node = node.parentElement) {
    x += node.scrollLeft;
    y += node.scrollTop;
    const style = getComputedStyle(node);
    if (style.overflowX === "visible" && style.overflowY === "visible") continue;
    scroller ??= node;
    if (!inside(content, node, panel)) visible = false;
  }
  let scrollerBox: Box | null = null;
  if (scroller) {
    const origin = panelOffset(scroller, panel);
    scrollerBox = {
      x: content.x - (origin.x + scroller.clientLeft),
      y: content.y + panel.clientHeight - (origin.y + scroller.clientTop),
      w: content.w,
      h: content.h,
    };
  }
  return { box: { ...content, x: content.x - x, y: content.y - y }, visible, scroller, scrollerBox };
}

/** Whether any of a box (in the scroller's content coordinates) is in the part of the list the player can see now. */
const inView = (box: Box, scroller: HTMLElement): boolean =>
  box.y < scroller.scrollTop + scroller.clientHeight && box.y + box.h > scroller.scrollTop
  && box.x < scroller.scrollLeft + scroller.clientWidth && box.x + box.w > scroller.scrollLeft;

/** A visible panel box in the content coordinates of the scroller it was seen in. */
function inScroller(box: Box, panel: HTMLElement, scroller: HTMLElement): Box {
  const origin = panelOffset(scroller, panel);
  return {
    x: box.x + scroller.scrollLeft - (origin.x + scroller.clientLeft),
    y: box.y + panel.clientHeight + scroller.scrollTop - (origin.y + scroller.clientTop),
    w: box.w,
    h: box.h,
  };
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
 * inverse scale about its own centre, so the button changes width while the words keep their shape. A `gentle` fade is
 * even over the whole movement: a cross-fade with what is under it, for a place that stays. The other fade is for a
 * button that leaves, and is over by half time.
 */
function slide(el: HTMLElement, at: Box, from: Box, to: Box, duration: number, fade = false, start = 1, gentle = false): Animation {
  const boxes = Array.from({ length: FRAMES + 1 }, (_, i) => mixed(from, to, easeControlMotion(i / FRAMES)));
  const timing = { duration, easing: "linear", fill: fade ? "forwards" as const : "none" as const };
  const label = el.querySelector<HTMLElement>("[data-corner-label]")?.animate(
    boxes.map((box) => ({ transform: `scale(${at.w / box.w}, ${at.h / box.h})` })), timing);
  const move = el.animate(boxes.map((box, i) => ({
    transformOrigin: "0 0",
    transform: `translate(${box.x - at.x}px, ${box.y - at.y}px) scale(${box.w / at.w}, ${box.h / at.h})`,
    // A button that leaves is gone by half time, before a new one begins to show.
    ...(fade ? { opacity: gentle ? start * (1 - i / FRAMES) : i * 2 >= FRAMES ? 0 : start * (1 - easeControlMotion((i * 2) / FRAMES)) } : {}),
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

/** Keep the last fade-in even after it finishes, for events that arrive late. */
const wordFades = new WeakMap<Element, Animation>();

export function wordsWereHidden(el: HTMLElement, at: number): boolean {
  const fade = wordFades.get(el);
  if (!fade || fade.playState === "idle" || typeof fade.startTime !== "number") return false;
  // These fades run linearly on the document timeline, on the same clock as the event.
  const duration = fade.effect?.getComputedTiming().duration;
  return typeof duration === "number" && at < fade.startTime + duration / 2;
}

/** Stops any fade-in still running on an element's labels. */
function unreveal(el: HTMLElement) {
  for (const label of el.querySelectorAll("[data-corner-label]")) wordFades.get(label)?.cancel();
}

/**
 * Brings an element's new words up under the old ones, which fade out above them over the whole movement. They are never
 * less than half there, so a word can be read in every frame. The press guard reads this as words still coming in.
 */
function reveal(el: HTMLElement, duration: number) {
  for (const label of el.querySelectorAll("[data-corner-label]")) {
    wordFades.set(label, label.animate([{ opacity: 0.5 }, { opacity: 1, offset: 0.5 }, { opacity: 1 }], { duration, easing: "linear" }));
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
  const done = wordFades.get(label)?.effect?.getComputedTiming().progress;
  return done == null ? 1 : Math.max(0.5, Math.min(1, 0.5 + done));
}

/**
 * A picture of a button, not a button: nothing that looks for controls (a press, focus, the board's own measuring) finds it.
 * Class names that only tests and controls go by stay behind; the font they set is written out.
 */
function pictureOf(el: HTMLElement): HTMLElement {
  // A stacked picture (see `stacked`) is already one, and keeps both its looks.
  if (el.querySelector("[data-corner-over]")) return el.cloneNode(true) as HTMLElement;
  // A disabled button draws its dimmed look from :disabled (or aria-disabled), so its picture is a disabled button too.
  const disabled = el instanceof HTMLButtonElement
    && (el.disabled || (el.getAttribute("aria-disabled") === "true" && !el.hasAttribute("data-corner-still")));
  const copy = document.createElement(disabled ? "button" : "div");
  if (copy instanceof HTMLButtonElement) { copy.disabled = true; copy.tabIndex = -1; copy.type = "button"; }
  copy.className = el.className.replace(/\bcorner-action-(?:primary|secondary-button|offer|turn)\b/g, "");
  copy.style.fontSize = getComputedStyle(el).fontSize;
  // The dimmed fill is see-through. Over a lit button its picture would look almost lit and the change would be one hard
  // step, so the picture brings the panel's own colour with it.
  if (disabled) copy.style.backgroundColor = "var(--color-slate-950)";
  // A button still lit under the pointer keeps the pointer's colour: the dimmed one takes no pointer, and a picture has none.
  else if (el.hasAttribute("data-corner-still") && el.matches(":hover")) copy.style.backgroundColor = getComputedStyle(el).backgroundColor;
  // What the picture shows, so the press guard can tell it from something else (see `useCornerPressGuard`).
  // A picture can be copied again while it still fades, and it already carries its action as `cornerWas`.
  const was = el.dataset.cornerPress ?? el.dataset.cornerWas;
  if (was) copy.dataset.cornerWas = was;
  copy.append(...Array.from(el.querySelectorAll("[data-corner-label]"), (label) => label.cloneNode(true)));
  return copy;
}

/**
 * A change taken up during a cross-fade: the picture to fade next is what is on screen, the button under the last picture
 * with the last button still over it at the strength the picture had reached. Keep just those two labels when a
 * transition is interrupted again.
 */
function stacked(under: HTMLElement, over: HTMLElement, opacity: number, label: number): HTMLElement {
  const copy = under.cloneNode(true) as HTMLElement;
  for (const each of copy.querySelectorAll<HTMLElement>("[data-corner-label]")) each.style.opacity = String(label);
  const top = over.cloneNode(true) as HTMLElement;
  top.querySelector("[data-corner-over]")?.remove();
  top.setAttribute("data-corner-over", "");
  Object.assign(top.style, {
    position: "absolute", left: "-1px", top: "-1px", width: "calc(100% + 2px)", height: "calc(100% + 2px)",
    minWidth: "0", minHeight: "0", margin: "0", transform: "none", opacity: String(opacity),
  });
  copy.append(top);
  return copy;
}

/**
 * Moves the corner panel from one set of buttons to the next. React commits the new buttons at their final places at once,
 * so a press, the layout and every measurement see only those; over them this plays one short movement of transform and
 * opacity alone, inside the panel's own box:
 * - a place whose words or colour changed keeps a picture of the old button on top, which cross-fades into the new one
 *   over the whole movement: in every frame the old words, the new ones or both can be read;
 * - a place whose box changed starts from where it was painted and slides to where it is;
 * - a new button fades in in the second half, and one that left fades out where it stood in the first.
 * A change during the movement starts from what is on screen (see `stacked`).
 *
 * Elements take part by `data-corner-slot` (the place) and `data-corner-face` (what it shows there).
 */
export function useCornerMotion(panelRef: RefObject<HTMLElement | null>): void {
  const pace = usePresentationPace();
  // Read by `controlMotionMs`; listening makes the panel draw again when the system setting changes, so a fade in flight stops.
  useMediaQuery("(prefers-reduced-motion: reduce)");
  const shown = useRef(new Map<string, Shown>());
  const pictures = useRef(new Map<string, Picture>());
  const width = useRef(0);
  /** Ends the stand-down of the buttons' colour transition once the movement is over. */
  const movingTimer = useRef(0);

  // Every insertion effect runs before any layout effect reads the page, so the buttons' new colours resolve with their
  // own transition standing down; the pass below keeps it down for a movement and lets it back otherwise.
  useInsertionEffect(() => {
    const panel = panelRef.current;
    if (panel) panel.dataset.cornerMoving = "";
  });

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
      labelMoves.get(old.fade)?.cancel();
      old.copy.remove();
      if (old.layer.childElementCount === 0) old.layer.remove();
    };
    const motionOn = typeof panel.animate === "function" && controlMotionMs(pace) > 0;
    // Turning motion off stops everything already in flight; the pass below then draws no movement.
    if (!motionOn) {
      for (const place of before.values()) {
        stop(place.move);
        place.move = undefined;
        place.enter?.cancel();
        place.enter = undefined;
        unreveal(place.el);
      }
      for (const slot of [...active.keys()]) dropPicture(slot);
    }
    const elements = Array.from(panel.querySelectorAll<HTMLElement>("[data-corner-slot]"));
    const now = new Map(elements.map((el) => [el.dataset.cornerSlot!, el]));
    const changed = before.size !== now.size
      || elements.some((el) => before.get(el.dataset.cornerSlot!)?.face !== el.dataset.cornerFace);
    if (!changed) {
      // No movement: the buttons' own colour transition is back, unless a movement is still running (and none is once
      // motion is off: it was stopped above).
      if (!motionOn) {
        window.clearTimeout(movingTimer.current);
        movingTimer.current = 0;
      }
      if (!movingTimer.current) delete panel.dataset.cornerMoving;
      // The same buttons, perhaps drawn anew (the attention glow, the board's size): the next change starts from these.
      for (const [slot, el] of now) Object.assign(before.get(slot)!, { el, ...placeOf(el, panel), copy: pictureOf(el) });
      width.current = panel.offsetWidth;
      return;
    }
    // The first buttons just appear, and so do the next ones after the screen changed size: the old places are gone.
    const settled = before.size > 0 && width.current === panel.offsetWidth;
    width.current = panel.offsetWidth;

    // The movement draws every change of a button's colour (its old picture fades out over it), so for as long as it runs
    // the buttons' own colour transition stays down (set by the insertion effect above): each change is one motion. One
    // started all the same is stopped before it paints. Buttons that just appear keep their transition.
    window.clearTimeout(movingTimer.current);
    movingTimer.current = 0;
    if (!(motionOn && settled)) delete panel.dataset.cornerMoving;
    if (motionOn && settled) {
      panel.dataset.cornerMoving = "";
      movingTimer.current = window.setTimeout(() => {
        movingTimer.current = 0;
        delete panel.dataset.cornerMoving;
      }, controlMotionMs(pace));
      if (typeof CSSTransition !== "undefined") {
        for (const el of elements) {
          for (const running of el.getAnimations?.() ?? []) if (running instanceof CSSTransition) running.cancel();
        }
      }
    }
    const duration = settled && typeof panel.animate === "function" ? controlMotionMs(pace) : 0;
    // Without a movement nothing keeps fading: the new buttons simply show.
    if (!duration) for (const slot of [...active.keys()]) dropPicture(slot);
    const after = new Map<string, Shown>();
    const fades: Fade[] = [];
    for (const [slot, el] of now) {
      const was = before.get(slot);
      const place = placeOf(el, panel);
      const box = place.box;
      const next: Shown = { face: el.dataset.cornerFace ?? "", ...place, copy: pictureOf(el), el, enter: was?.enter };
      after.set(slot, next);
      if (!duration) {
        stop(was?.move);
        was?.enter?.cancel();
        next.enter = undefined;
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
          const host = prev.layer.parentElement;
          const copy = opacity > 0 ? pictureOf(prev.copy) : prev.copy;
          dropPicture(slot);
          if (opacity > 0 && host?.isConnected) {
            fades.push({ slot, copy, at: cur, from: cur, to: cur, start: opacity, host, topDown: host !== panel, list: prev.list });
          }
        }
        // A new button shows in the second half, after anything that left has faded out.
        next.enter = el.animate([{ opacity: 0, transform: "scaleX(.8)" }, { opacity: 0, transform: "scaleX(.9)", offset: 0.5 }, { opacity: 1, transform: "none" }],
          { duration, easing: "linear" });
        wordFades.set(el, next.enter);
        continue;
      }
      const from = paintedBox(was);
      stop(was.move);
      if (was.face !== next.face) {
        const prev = active.get(slot);
        const labelFade = labelOpacity(el);
        // What goes out over the new words: the old picture, or the one still fading.
        let copy = was.copy;
        const placeScroller = place.scroller;
        const scroller = placeScroller && placeScroller.isConnected && panel.contains(placeScroller) ? placeScroller : null;
        const toLocal = scroller ? place.scrollerBox : null;
        const oldLocal = scroller
          ? was.scroller === scroller && was.scrollerBox ? was.scrollerBox : inScroller(was.box, panel, scroller)
          : null;
        // A row that was in view but is outside the list's box now (the list shrank) is drawn over the panel instead.
        if (scroller && toLocal && oldLocal && inView(oldLocal, scroller)) {
          const oldBase = oldLocal;
          const oldPainted = was.move ? inScroller(from, panel, scroller) : oldBase;
          const sameHost = prev && prev.layer.parentElement === scroller ? prev : null;
          const prevOpacity = sameHost ? opacityOf(sameHost.copy) : 0;
          let at = oldBase;
          let fadeFrom = oldPainted;
          // A button still fading in leaves from the strength it has reached.
          let start = Math.min(enteredOpacity(was), labelFade);
          if (sameHost) {
            if (prevOpacity > 0) {
              copy = pictureOf(sameHost.copy);
              at = paintedPicture(sameHost);
              fadeFrom = at;
              start = prevOpacity;
            } else {
              at = oldPainted;
              fadeFrom = oldPainted;
              start = labelFade;
            }
          }
          dropPicture(slot);
          if (start > 0) {
            fades.push({ slot, copy, at, from: fadeFrom, to: toLocal, start, host: scroller, topDown: true, list: null, gentle: true });
          }
        } else {
          const sameHost = prev && prev.layer.parentElement === panel ? prev : null;
          const prevOpacity = sameHost ? opacityOf(sameHost.copy) : 0;
          let at = was.box;
          const fadeFrom = from;
          let start = Math.min(enteredOpacity(was), labelFade);
          if (sameHost) {
            at = from;
            if (prevOpacity > 0) {
              copy = stacked(was.copy, sameHost.copy, prevOpacity, labelFade);
              start = enteredOpacity(was);
            } else {
              start = labelFade;
            }
          }
          dropPicture(slot);
          if (was.visible && place.visible && start > 0) {
            fades.push({ slot, copy, at, from: fadeFrom, to: box, start, host: panel, topDown: false, list: scroller, gentle: true });
          }
        }
        // New words come up as the outgoing ones go, also when a change takes over a running crossfade. When the outgoing
        // words are the ones coming back (a choice made and undone quickly) or only the colour changes, they stay readable
        // throughout: any fade-in still running on them stops.
        unreveal(el);
        const outgoing = copy.querySelector("[data-corner-over]") ? was.copy : copy;
        if (outgoing.textContent !== next.copy.textContent) reveal(el, duration);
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
        const oldScroller = was.scroller;
        const scroller = oldScroller && oldScroller.isConnected && panel.contains(oldScroller) ? oldScroller : null;
        const base = scroller ? was.scrollerBox ?? inScroller(was.box, panel, scroller) : null;
        if (scroller && base && inView(base, scroller)) {
          const painted = was.move ? inScroller(from, panel, scroller) : base;
          const sameHost = prev && prev.layer.parentElement === scroller ? prev : null;
          const prevOpacity = sameHost ? opacityOf(sameHost.copy) : 0;
          const labelFade = labelOpacity(was.el);
          let copy = was.copy;
          let at = base;
          let fadeFrom = painted;
          // A button that leaves while it is still fading in starts from the strength it has reached.
          let start = Math.min(enteredOpacity(was), labelFade);
          if (sameHost) {
            if (prevOpacity > 0) {
              copy = pictureOf(sameHost.copy);
              at = paintedPicture(sameHost);
              fadeFrom = at;
              start = prevOpacity;
            } else {
              at = painted;
              fadeFrom = painted;
              start = labelFade;
            }
          }
          dropPicture(slot);
          if (start > 0) {
            fades.push({ slot, copy, at, from: fadeFrom, to: base, start, host: scroller, topDown: true, list: null });
          }
          continue;
        }
        const sameHost = prev && prev.layer.parentElement === panel ? prev : null;
        const labelFade = labelOpacity(was.el);
        let copy = was.copy;
        let at = was.box;
        let fadeFrom = from;
        // A button that leaves while it is still fading in starts from the strength it has reached.
        let start = Math.min(enteredOpacity(was), labelFade);
        if (sameHost) {
          const prevOpacity = opacityOf(sameHost.copy);
          if (prevOpacity > 0) {
            copy = pictureOf(sameHost.copy);
            at = paintedPicture(sameHost);
            fadeFrom = at;
            start = prevOpacity;
          } else {
            at = from;
            start = labelFade;
          }
        }
        dropPicture(slot);
        if (was.visible && start > 0) {
          fades.push({ slot, copy, at, from: fadeFrom, to: was.box, start, host: panel, topDown: false, list: scroller });
        }
      }
    }
    shown.current = after;
    if (fades.length === 0) return;

    const layers = new Map<HTMLElement, HTMLElement>();
    const layerOf = (host: HTMLElement) => {
      let layer = layers.get(host);
      if (!layer) {
        layer = document.createElement("div");
        layer.className = "corner-action-fading";
        layer.setAttribute("aria-hidden", "true");
        layer.inert = true;
        layers.set(host, layer);
        host.append(layer);
      }
      return layer;
    };
    for (const { copy, at, host, topDown } of fades) {
      Object.assign(copy.style, {
        position: "absolute",
        left: `${at.x}px`,
        top: topDown ? `${at.y}px` : `calc(100% + ${at.y}px)`,
        width: `${at.w}px`,
        height: `${at.h}px`,
        margin: "0",
      });
      layerOf(host).append(copy);
    }
    for (const { slot, copy, at, from, to, start, host, list, gentle } of fades) {
      const layer = layerOf(host);
      const fade = slide(copy, at, from, to, duration, true, start, gentle);
      const picture: Picture = { copy, fade, layer, from, to, list, listTop: list?.scrollTop ?? 0 };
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
      // A picture drawn over the panel cannot follow its list: once the list is scrolled, it would sit over another row.
      for (const [slot, picture] of active) {
        if (!picture.list || picture.list.scrollTop === picture.listTop) continue;
        active.delete(slot);
        picture.fade.cancel();
        labelMoves.get(picture.fade)?.cancel();
        picture.copy.remove();
        if (picture.layer.childElementCount === 0) picture.layer.remove();
      }
      for (const place of shown.current.values()) if (place.el.isConnected) Object.assign(place, placeOf(place.el, panel));
    };
    panel?.addEventListener("scroll", scrolled, { capture: true, passive: true });
    return () => {
      panel?.removeEventListener("scroll", scrolled, { capture: true });
      places.clear();
      for (const picture of active.values()) {
        picture.fade.cancel();
        labelMoves.get(picture.fade)?.cancel();
      }
      active.clear();
      window.clearTimeout(movingTimer.current);
    };
  }, [panelRef]);
}
