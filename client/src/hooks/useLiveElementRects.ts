import { useEffect, useRef, useState } from "react";
import { measureSurface } from "../components/animation/cardVfx/cardAnchors";
import { visibleRect } from "../utils/visibleRect.ts";

/** A tilted element's own box, measured about the same centre as its
 *  axis-aligned bounds. */
export interface LiveOutline {
  /** The element's own width and height at its current scale. */
  width: number;
  height: number;
  /** Clockwise rotation about the box centre, in degrees. */
  angleDeg: number;
}

/** The part of a `DOMRect` an arrow needs. */
export interface LiveRect {
  left: number;
  top: number;
  width: number;
  height: number;
  /** Present when a 2D CSS transform tilts or scales the element: `width` and
   *  `height` above are then the bounds of the *transformed* box, which are
   *  larger than the card itself. Endpoint geometry uses this to meet the
   *  visible edge of a tapped (quarter-turned) card instead of its portrait
   *  box. Dropped when a scrolling ancestor clips the box. */
  outline?: LiveOutline;
  /** A turned card that a row's edge cuts: the whole card, with its
   *  outline. The box above is then only the upright part that shows. */
  painted?: LiveRect;
}

/**
 * Selectors for one anchor, most specific first. An object arrow lists its card
 * and then the HUD plate of the seat that controls it; a player arrow lists the
 * seat plate before the rail tab that also carries `data-player-hud`.
 */
export type AnchorSelectors = readonly string[];

export type AnchorTarget = string | Element;
export type AnchorTargets = readonly AnchorTarget[];

const elementKeys = new WeakMap<Element, number>();
let nextElementKey = 0;

const EMPTY: ReadonlyMap<string, LiveRect> = new Map();
/** Frames of stillness after which the loop parks. Long enough that a CSS
 *  transition's first frame and a late layout pass are both still followed. */
const SETTLE_FRAMES = 3;
/** Frames to keep measuring after a CSS transition or keyed animation starts.
 *  A card flight runs for hundreds of milliseconds; parking after three frames
 *  would freeze the arrow mid-flight. The bound is what keeps an infinite
 *  decorative animation from holding a per-frame cost forever — its
 *  `animationend` never comes, so only this ceiling stops the loop. */
const ANIMATED_SETTLE_FRAMES = 48;
/** Hard ceiling even if the page reports a finite animation running forever. */
export const MAX_MEASURE_FRAMES = 120;
const RECT_EPSILON = 0.5;
/** Every arrow overlay marks itself with this so its own rendering cannot wake
 *  the measurement loop that produced it. */
const OVERLAY_SELECTOR = "[data-arrow-overlay]";

function rectsDiffer(previous: LiveRect | undefined, next: LiveRect): boolean {
  if (previous == null) return true;
  if (
    Math.abs(previous.left - next.left) > RECT_EPSILON
    || Math.abs(previous.top - next.top) > RECT_EPSILON
    || Math.abs(previous.width - next.width) > RECT_EPSILON
    || Math.abs(previous.height - next.height) > RECT_EPSILON
  ) {
    return true;
  }
  const before = previous.outline;
  const after = next.outline;
  if (before === undefined || after === undefined) return before !== after;
  return Math.abs(before.width - after.width) > RECT_EPSILON
    || Math.abs(before.height - after.height) > RECT_EPSILON
    || Math.abs(before.angleDeg - after.angleDeg) > 0.01;
}

function signatureOf(anchors: ReadonlyMap<string, AnchorTargets>): string {
  let signature = "";
  for (const [key, selectors] of anchors) {
    const targets = selectors.map(target => {
      if (typeof target === "string") return target;
      let id = elementKeys.get(target);
      if (id === undefined) { id = ++nextElementKey; elementKeys.set(target, id); }
      return `element:${id}`;
    });
    signature += `${key}\u0001${targets.join("\u0002")}\u0003`;
  }
  return signature;
}

function liveRectOf(element: Element, measure?: (element: Element) => LiveRect): LiveRect {
  const raw = element.getBoundingClientRect();
  const rect: LiveRect = measure ? measure(element) : visibleRect(element);
  const box: LiveRect = { left: rect.left, top: rect.top, width: rect.width, height: rect.height, outline: rect.outline };
  const clipped = rect.top !== raw.top || rect.height !== raw.height || rect.left !== raw.left || rect.width !== raw.width;
  if (measure) return rect.painted ? { ...box, painted: rect.painted } : box;
  return clipped ? keepPainted(element, box, raw) : outlined(element, box);
}

/** `shown`, the part of `element` left in view, with the whole card beside it
 *  where the card is turned: its painted shape reaches less far than its bounds. */
export function keepPainted(element: Element, shown: LiveRect, whole: LiveRect): LiveRect {
  const painted = outlined(element, { left: whole.left, top: whole.top, width: whole.width, height: whole.height });
  return painted.outline ? { ...shown, painted } : shown;
}

/** A tilted card's bounding box reaches well past the card, so an arrow ending
 *  on that box floats beside it or buries its head in the card. Rather than
 *  guessing a shrunken box, keep the measured bounds and describe the card's
 *  own turned box beside them; `trimArrowEndpoints` intersects the arrow with
 *  that outline. A quarter turn is therefore exact (its bounds *are* the
 *  card's visible edge), and an arbitrary tilt no longer stops short. */
export function outlined(element: Element, box: LiveRect): LiveRect {
  if (!(element instanceof HTMLElement) || element.offsetWidth <= 0 || element.offsetHeight <= 0) {
    return box;
  }
  // Working out the turn walks every ancestor's computed style, which on a
  // crowded board every frame of a scroll is most of the arrows' cost. A card
  // carried by a scroll keeps its turn, so the outline is reused while the
  // card's bounds, layout size and own transform are unchanged; a turn or a
  // tilt changes the bounds.
  const cached = outlineCache.get(element);
  if (
    cached
    && Math.abs(cached.width - box.width) <= RECT_EPSILON
    && Math.abs(cached.height - box.height) <= RECT_EPSILON
    && cached.offsetWidth === element.offsetWidth
    && cached.offsetHeight === element.offsetHeight
    && cached.transform === element.style.transform
  ) {
    return cached.outline ? { ...box, outline: cached.outline } : box;
  }
  const outline = measureOutline(element, box);
  outlineCache.set(element, {
    width: box.width,
    height: box.height,
    offsetWidth: element.offsetWidth,
    offsetHeight: element.offsetHeight,
    transform: element.style.transform,
    outline,
  });
  return outline ? { ...box, outline } : box;
}

interface CachedOutline {
  width: number;
  height: number;
  offsetWidth: number;
  offsetHeight: number;
  transform: string;
  outline: LiveOutline | undefined;
}

const outlineCache = new WeakMap<Element, CachedOutline>();

function measureOutline(element: HTMLElement, box: LiveRect): LiveOutline | undefined {
  const { pose: { w, h, angleDeg } } = measureSurface(element, { left: 0, top: 0 } as DOMRectReadOnly);
  if (Math.abs(angleDeg) < 0.01) return undefined;
  const radians = angleDeg * Math.PI / 180;
  const boundsWidth = Math.abs(Math.cos(radians)) * w + Math.abs(Math.sin(radians)) * h;
  // CSS zoom scales painted bounds but not offsetWidth or the transform matrix.
  const zoom = boundsWidth > 0 ? box.width / boundsWidth : 1;
  return { width: w * zoom, height: h * zoom, angleDeg };
}

interface ScrollingAncestor {
  parent: Element;
  scrollsX: boolean;
  scrollsY: boolean;
}

interface CachedOverflow {
  scrollsX: boolean;
  scrollsY: boolean;
  resizes: number;
}

/** Whether each box scrolls, read from its computed style once and kept until
 *  that box's own class or style changes (a creature row turns its overflow on
 *  and off through its inline style as it shrinks and grows, keeping its
 *  cards) or the window resizes. A plain scroll changes neither, so scrolling
 *  reads no styles. */
const overflowCache = new WeakMap<Element, CachedOverflow>();
let resizeGeneration = 0;

let overflowWatcher: MutationObserver | null = null;

/** One page-wide watcher, installed on first use and kept for the page's life,
 *  so a box's overflow is forgotten when its own class or style changes even
 *  while no measuring loop is running, and a loop starting (as when the arrows
 *  of an attack declaration mount) need not forget anything. */
function watchOverflow(): void {
  if (overflowWatcher !== null || typeof document === "undefined" || !document.body) return;
  if (typeof MutationObserver !== "undefined") {
    overflowWatcher = new MutationObserver((records) => {
      for (const record of records) overflowCache.delete(record.target as Element);
    });
    overflowWatcher.observe(document.body, { subtree: true, attributes: true, attributeFilter: ["class", "style"] });
  }
  // Media rules can change any box's overflow when the window resizes.
  window.addEventListener("resize", () => { resizeGeneration += 1; });
}

function overflowOf(parent: Element): CachedOverflow {
  watchOverflow();
  const cached = overflowCache.get(parent);
  if (cached && cached.resizes === resizeGeneration) return cached;
  const { overflowX, overflowY } = getComputedStyle(parent);
  const overflow = {
    scrollsX: overflowX === "auto" || overflowX === "scroll",
    scrollsY: overflowY === "auto" || overflowY === "scroll",
    resizes: resizeGeneration,
  };
  overflowCache.set(parent, overflow);
  return overflow;
}

/** The ancestors of `element` that scroll, nearest first. */
function scrollingAncestors(element: Element): readonly ScrollingAncestor[] {
  const ancestors: ScrollingAncestor[] = [];
  for (let parent = element.parentElement; parent; parent = parent.parentElement) {
    if (parent === document.body || parent === document.documentElement) break;
    const { scrollsX, scrollsY } = overflowOf(parent);
    if (scrollsX || scrollsY) ancestors.push({ parent, scrollsX, scrollsY });
  }
  return ancestors;
}

/** The part of `rect` that shows inside the window and every scrolling
 *  ancestor, or `null` when none does (a creature scrolled out of its crowded
 *  grid is laid out but not seen, so an arrow must use the next anchor). */
export function visiblePart(element: Element, rect: LiveRect): LiveRect | null {
  let left = rect.left;
  let top = rect.top;
  let right = rect.left + rect.width;
  let bottom = rect.top + rect.height;
  if (right <= 0 || bottom <= 0 || left >= window.innerWidth || top >= window.innerHeight) {
    return null;
  }
  let clipped = false;
  for (const { parent, scrollsX, scrollsY } of scrollingAncestors(element)) {
    const frame = parent.getBoundingClientRect();
    if (scrollsX) {
      const beforeLeft = left;
      const beforeRight = right;
      left = Math.max(left, frame.left);
      right = Math.min(right, frame.right);
      if (left !== beforeLeft || right !== beforeRight) clipped = true;
      if (right <= left) return null;
    }
    if (scrollsY) {
      const beforeTop = top;
      const beforeBottom = bottom;
      top = Math.max(top, frame.top);
      bottom = Math.min(bottom, frame.bottom);
      if (top !== beforeTop || bottom !== beforeBottom) clipped = true;
      if (bottom <= top) return null;
    }
  }
  const shown: LiveRect = { left, top, width: right - left, height: bottom - top };
  // A clipped box no longer shares the card's centre: its outline goes with the whole card.
  const painted = rect.painted ?? (clipped && rect.outline ? rect : undefined);
  if (painted) return { ...shown, painted };
  return !clipped && rect.outline ? { ...shown, outline: rect.outline } : shown;
}

/** Whether any finite animation is still running on the page. A native
 *  (Web Animations) move changes no attribute and raises no start or end event,
 *  so this is the only signal that a card is still travelling. Endless
 *  decorative loops do not count, and neither do arrow overlays animating
 *  themselves. */
export function cardsInMotion(): boolean {
  if (typeof document.getAnimations !== "function") return false;
  // Asked by every overlay render; the answer holds for one animation frame.
  const frame = document.timeline?.currentTime;
  if (typeof frame === "number" && frame === motionAnswer.frame) return motionAnswer.moving;
  const moving = anyCardAnimating();
  if (typeof frame === "number") {
    motionAnswer.frame = frame;
    motionAnswer.moving = moving;
  }
  return moving;
}

const motionAnswer: { frame: number | null; moving: boolean } = { frame: null, moving: false };

/** A gesture wake can follow the frame's idle sample. Inspect the live list, including
 * finite animations with a pending play task, without replacing the overlay sample. */
export function cardsInMotionNow(): boolean {
  return typeof document.getAnimations === "function" && anyCardAnimating(true);
}

function anyCardAnimating(includePending = false): boolean {
  return document.getAnimations().some((animation) => {
    if (animation.playState !== "running" && !(includePending && animation.pending)) return false;
    const end = animation.effect?.getComputedTiming().endTime;
    if (typeof end !== "number" || !Number.isFinite(end)) return false;
    const target = (animation.effect as KeyframeEffect | null)?.target ?? null;
    return !(target instanceof Element && target.closest(OVERLAY_SELECTOR));
  });
}

/** Glows and embers that move for as long as combat lasts and never move anything else. */
const AMBIENT_SELECTOR = "[data-ambient-motion]";

/** True for a mutation that moves no card or plate: an arrow overlay drawing itself, or
 *  an endless decoration's next frame. */
export function isOverlayMutation(record: MutationRecord): boolean {
  if (record.type === "attributes" && record.target instanceof Element && record.target.closest(AMBIENT_SELECTOR)) return true;
  if (record.target instanceof Element && record.target.closest(OVERLAY_SELECTOR)) {
    return true;
  }
  if (record.type !== "childList") return false;
  const nodes = [...record.addedNodes, ...record.removedNodes];
  return nodes.length > 0
    && nodes.every((node) => node instanceof Element && node.matches(OVERLAY_SELECTOR));
}

/** True for a CSS transition/animation event raised by an arrow overlay. The
 *  concerning arrows' flowing dash runs forever; its `animationstart` must not
 *  wake the measurement loop, or every new arrow would hold a 48-frame sweep. */
function isOverlayEvent(event: Event): boolean {
  return event.target instanceof Element && event.target.closest(OVERLAY_SELECTOR) !== null;
}

/** Told when something may have moved a box on the board. */
export interface BoardMotionListener {
  /** The layout may have changed at once. */
  wake: () => void;
  /** A transition or animation started, so boxes may move for a while. */
  wakeAnimated: () => void;
  /** A transition or animation ended. */
  wakeSettled: () => void;
}

/** Watch everything on the page that can move a card or a seat plate, except the
 *  arrow overlays drawing themselves. Returns the way to stop. */
export function watchBoardMotion({ wake, wakeAnimated, wakeSettled }: BoardMotionListener): () => void {
  function onTransitionStart(event: Event): void {
    if (!isOverlayEvent(event)) wakeAnimated();
  }

  function onTransitionSettled(event: Event): void {
    if (!isOverlayEvent(event)) wakeSettled();
  }

  window.addEventListener("resize", wake);
  window.visualViewport?.addEventListener("resize", wake);
  window.visualViewport?.addEventListener("scroll", wake);
  // Capture-phase `scroll` catches scrolling inside inner containers (the
  // crowded-creature overflow grid, the stack pile) where no window resize
  // ever fires.
  window.addEventListener("scroll", wake, true);
  // A hover scale, plate growth or card flight moves its box over many
  // frames; follow those, then settle again.
  document.addEventListener("transitionrun", onTransitionStart, true);
  document.addEventListener("animationstart", onTransitionStart, true);
  document.addEventListener("transitionend", onTransitionSettled, true);
  document.addEventListener("transitioncancel", onTransitionSettled, true);
  document.addEventListener("animationend", onTransitionSettled, true);
  document.addEventListener("animationcancel", onTransitionSettled, true);
  document.addEventListener("visibilitychange", wake);

  // The one signal that covers "the layout changed without a resize": a card
  // mounts or leaves, the log docks, the board switches between focused and
  // split, or an inline style/class moves a plate.
  const mutations = typeof MutationObserver === "undefined" ? null : new MutationObserver((records) => {
    if (records.every(isOverlayMutation)) return;
    wake();
  });
  mutations?.observe(document.body, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
    // `data-grouped-ids` decides which representative stands for a covered
    // card: regrouping can retarget an arrow without moving or resizing the
    // representative's box.
    // A waiting spell copy can take off without a resize or CSS animation event.
    attributeFilter: ["class", "style", "hidden", "inert", "aria-hidden", "data-grouped-ids", "data-copy-peel"],
  });

  return () => {
    window.removeEventListener("resize", wake);
    window.visualViewport?.removeEventListener("resize", wake);
    window.visualViewport?.removeEventListener("scroll", wake);
    window.removeEventListener("scroll", wake, true);
    document.removeEventListener("transitionrun", onTransitionStart, true);
    document.removeEventListener("animationstart", onTransitionStart, true);
    document.removeEventListener("transitionend", onTransitionSettled, true);
    document.removeEventListener("transitioncancel", onTransitionSettled, true);
    document.removeEventListener("animationend", onTransitionSettled, true);
    document.removeEventListener("animationcancel", onTransitionSettled, true);
    document.removeEventListener("visibilitychange", wake);
    mutations?.disconnect();
  };
}

/** The box of `element` that shows on screen, or null when none of it does. A
 *  card pinned to the edge of its scrolled-away row keeps its zero-height edge. */
export function shownRect(element: Element, measure?: (element: Element) => LiveRect): LiveRect | null {
  const rect = liveRectOf(element, measure);
  if (rect.width <= 0 && rect.height <= 0) return null;
  // Board rows retain edge-pinned anchors; an unseen drawer member
  // must yield to its counted pile or seat instead.
  if (rect.width > 0 && rect.height === 0) {
    return element.closest('[role="dialog"] [data-card-swing-clip]') ? null : rect;
  }
  return visiblePart(element, rect);
}

/**
 * Live bounding rects for a set of DOM anchors.
 *
 * Measurement is event-driven, not a permanent loop: a requestAnimationFrame
 * pass runs only after something that can move a box — scroll, resize, a CSS
 * transition or animation, a mutation in the document (a card appearing or
 * leaving, the log docking, a layout switch), or a resize reported for an
 * anchor or the page — and parks after {@link SETTLE_FRAMES} still frames (or
 * the longer {@link ANIMATED_SETTLE_FRAMES} ceiling after a CSS transition).
 * That is what makes every arrow layer follow the board instead of freezing at
 * the end of its one initial sweep.
 *
 * `measure` lets an overlay substitute its own rect (the stack pile clips its
 * entries to the visible band).
 */
export function useLiveElementRects(
  anchors: ReadonlyMap<string, AnchorTargets>,
  measure?: (element: Element) => LiveRect,
): ReadonlyMap<string, LiveRect> {
  const [rects, setRects] = useState<ReadonlyMap<string, LiveRect>>(EMPTY);
  const anchorsRef = useRef(anchors);
  anchorsRef.current = anchors;
  const measureRef = useRef(measure);
  measureRef.current = measure;
  const signature = signatureOf(anchors);

  useEffect(() => {
    if (anchorsRef.current.size === 0) {
      setRects((previous) => (previous.size === 0 ? previous : EMPTY));
      return;
    }

    let rafId = 0;
    let settledFrames = 0;
    let measuredFrames = 0;
    let settleFrames = SETTLE_FRAMES;
    let disposed = false;
    // Kept across wakes so re-measuring a settled board does not push an
    // identical map (and an identical render) back into React.
    let previous = new Map<string, LiveRect>();

    // Cards change size without moving the page or the window.
    let resizeObserver: ResizeObserver | null = null;
    const observed = new Set<Element>();
    if (typeof ResizeObserver !== "undefined") {
      resizeObserver = new ResizeObserver(() => wake());
      resizeObserver.observe(document.documentElement);
      resizeObserver.observe(document.body);
    }

    function observe(element: Element): void {
      if (resizeObserver == null || observed.has(element)) return;
      observed.add(element);
      resizeObserver.observe(element);
    }

    function schedule(): void {
      if (disposed || rafId !== 0) return;
      rafId = requestAnimationFrame(poll);
    }

    function poll(): void {
      rafId = 0;
      if (disposed) return;

      measuredFrames += 1;
      const next = new Map<string, LiveRect>();
      const seen = new Set<Element>();
      const measured = new Map<Element, LiveRect | null>();
      const matches = new Map<string, NodeListOf<Element>>();
      let changed = false;

      // Walk every match of every selector instead of taking the first: a
      // surface that is in the document but `display:none` (a tab panel an
      // opponent's board is parked in) measures 0x0, and one scrolled out of
      // its grid is not seen; the next match or anchor is the real one. A custom
      // `measure` may report a zero-height anchor pinned to a scrollport edge.
      function firstVisible(selectors: AnchorTargets): LiveRect | null {
        for (const selector of selectors) {
          let elements: Iterable<Element>;
          if (typeof selector === "string") {
            let found = matches.get(selector);
            if (!found) {
              found = document.querySelectorAll(selector);
              matches.set(selector, found);
            }
            elements = found;
          } else {
            elements = [selector];
          }
          for (const element of elements) {
            seen.add(element);
            observe(element);
            if (measured.has(element)) {
              const cached = measured.get(element);
              if (cached) return cached;
              continue;
            }
            const shown = shownRect(element, measureRef.current);
            measured.set(element, shown);
            if (shown) return shown;
          }
        }
        return null;
      }

      for (const [key, selectors] of anchorsRef.current) {
        const measured = firstVisible(selectors);
        if (!measured) continue;
        next.set(key, measured);
        if (rectsDiffer(previous.get(key), measured)) changed = true;
      }
      if (next.size !== previous.size) changed = true;
      // Replaced cards (a focus or layout switch) must not stay retained.
      for (const element of observed) {
        if (seen.has(element)) continue;
        observed.delete(element);
        resizeObserver?.unobserve(element);
      }

      if (changed) {
        // Compare the next poll against the rects actually rendered, not the
        // previous poll: a slow move of less than `RECT_EPSILON` per frame must
        // still reach the arrows once it has accumulated.
        previous = next;
        settledFrames = 0;
        setRects(next);
      } else {
        settledFrames += 1;
      }
      if (measuredFrames < MAX_MEASURE_FRAMES && (settledFrames < settleFrames || cardsInMotion())) schedule();
    }

    function wake(): void {
      settledFrames = 0;
      if (rafId === 0) measuredFrames = 0;
      schedule();
    }

    function wakeAnimated(): void {
      settleFrames = ANIMATED_SETTLE_FRAMES;
      settledFrames = 0;
      if (rafId === 0) measuredFrames = 0;
      schedule();
    }

    function wakeSettled(): void {
      settleFrames = SETTLE_FRAMES;
      settledFrames = 0;
      if (rafId === 0) measuredFrames = 0;
      schedule();
    }

    wake();

    const stopWatching = watchBoardMotion({ wake, wakeAnimated, wakeSettled });

    return () => {
      disposed = true;
      if (rafId !== 0) cancelAnimationFrame(rafId);
      stopWatching();
      resizeObserver?.disconnect();
    };
  }, [signature]);

  return rects;
}
