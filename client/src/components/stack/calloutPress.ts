import type { RefObject } from "react";

/**
 * Whose a press is while the stack's ability bubble moves. The bubble is painted then but
 * takes no pointer, so that a mouse keeps the hover of what is beneath it; a press or a
 * finger on it is still the bubble's, never that of the board it is drawn over.
 */

/** The bubbles drawn now that take no pointer. */
const movingCallouts = new Set<RefObject<HTMLElement | null>>();

/** Registers a bubble that is painted but takes no pointer. Returns its removal. */
export function registerMovingCallout(callout: RefObject<HTMLElement | null>): () => void {
  movingCallouts.add(callout);
  return () => {
    movingCallouts.delete(callout);
  };
}

/**
 * Whether a moving bubble is the topmost thing painted at this point. Hit testing decides,
 * with the bubble taking the pointer for the length of the test: this also respects its
 * rounded corners, a hidden bubble and a menu drawn over it, with no geometry of our own.
 */
export function isOnMovingCallout(clientX: number, clientY: number): boolean {
  for (const { current: bubble } of movingCallouts) {
    if (!bubble) continue;
    const previous = bubble.style.pointerEvents;
    bubble.style.pointerEvents = "auto";
    try {
      const hit = document.elementFromPoint(clientX, clientY);
      if (hit && bubble.contains(hit)) return true;
    } finally {
      bubble.style.pointerEvents = previous;
    }
  }
  return false;
}

interface SwallowedPress {
  /** Where it was pressed, then where it was let go: its click and context menu come there. */
  clientX: number;
  clientY: number;
  /** Only the main button's press ends in a click. */
  button: number;
  down: boolean;
  /** Its click has come, or it was called off: no context menu follows. */
  finished: boolean;
}

/**
 * The presses a moving bubble took, by pointer. The click and context menu that belong to a
 * press can come after its release, after other presses, and after the bubble has come to
 * rest or unmounted, so each is kept here until they have come and something presses again.
 */
const swallowed = new Map<number, SwallowedPress>();
/** Who has just asked for a context menu that is not a swallowed press's: a key, or another pointer's right button. */
let nextMenu: "key" | "pointer" | null = null;
let listening: AbortController | null = null;

/** How far from its press or release, in px, a finger's click or context menu can come. */
const SAME_PLACE_PX = 10;
/** How far a finger that rests may stray, in px: beyond this it slides. */
const RESTING_PX = 3;

interface ClientPoint {
  clientX: number;
  clientY: number;
}

function isWithin(px: number, a: ClientPoint, b: ClientPoint): boolean {
  return Math.abs(a.clientX - b.clientX) <= px && Math.abs(a.clientY - b.clientY) <= px;
}

/** Whether a finger last at `from` has rested there until now, and not slid. */
export function hasRested(from: ClientPoint, now: ClientPoint): boolean {
  return isWithin(RESTING_PX, from, now);
}

/** The swallowed press this click or context menu belongs to, if any. */
function pressOf(event: MouseEvent): SwallowedPress | undefined {
  // A click with detail 0 is the keyboard's (Enter/Space).
  if (event.type === "click" && event.detail === 0) return undefined;
  const pointerId = "pointerId" in event ? (event as PointerEvent).pointerId : null;
  for (const [id, press] of swallowed) {
    if (pointerId !== null && pointerId !== id) continue;
    // Browsers that send these as plain mouse events do not name the pointer, and a keyboard's
    // context menu may carry the mouse's id: the key and the place tell whose they are.
    if (event.type === "contextmenu") {
      const isAnothers = nextMenu === "key" || (nextMenu === "pointer" && pointerId === null);
      if (!isAnothers && isWithin(SAME_PLACE_PX, press, event) && !press.finished) return press;
      continue;
    }
    if (pointerId !== null) return press;
    // A click comes only after its press was let go.
    if (isWithin(SAME_PLACE_PX, press, event) && !(event.type === "click" && press.down)) return press;
  }
  return undefined;
}

function listen() {
  if (listening) return;
  listening = new AbortController();
  const options = { capture: true, signal: listening.signal };
  window.addEventListener("pointerdown", (event) => {
    nextMenu = event.button === 2 ? "pointer" : null;
    // A pointer's next press begins a new interaction. Another pointer's leaves this one's
    // alone unless nothing more of it is to come.
    for (const [id, press] of swallowed) {
      if (id === event.pointerId || (!press.down && (press.finished || press.button !== 0))) swallowed.delete(id);
    }
    if (swallowed.size > 0) return;
    listening?.abort();
    listening = null;
  }, options);
  const letGo = (event: PointerEvent) => {
    const press = swallowed.get(event.pointerId);
    if (!press?.down) return;
    press.down = false;
    if (event.type === "pointercancel") {
      press.finished = true;
      return;
    }
    press.clientX = event.clientX;
    press.clientY = event.clientY;
  };
  window.addEventListener("pointerup", letGo, options);
  window.addEventListener("pointercancel", letGo, options);
  window.addEventListener("keydown", (event) => {
    if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) nextMenu = "key";
  }, options);
  const stop = (event: MouseEvent) => {
    const press = pressOf(event);
    if (event.type === "contextmenu") nextMenu = null;
    if (!press) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.type === "click") press.finished = true;
  };
  for (const type of ["mousedown", "click", "auxclick", "dblclick", "contextmenu"] as const) {
    window.addEventListener(type, stop, options);
  }
}

/**
 * Swallows a press that landed on a moving bubble, with its own click and context menu; every
 * other pointer's, and the keyboard's, still arrive. The press stops here, at the document in
 * the capture phase, so React's root and the board never see it, while the app's window and
 * document listeners (which close menus) still do.
 */
export function swallowPress(event: PointerEvent): void {
  event.preventDefault();
  event.stopPropagation();
  const { pointerId, clientX, clientY, button } = event;
  swallowed.set(pointerId, { clientX, clientY, button, down: true, finished: false });
  nextMenu = null;
  listen();
}

/** Whether a bubble, moving or at rest, is the topmost thing painted at this point. */
function isOnCallout(clientX: number, clientY: number): boolean {
  return isOnMovingCallout(clientX, clientY)
    || document.elementFromPoint(clientX, clientY)?.closest("[data-stack-callout]") != null;
}

/**
 * Whether this contact is with a moving bubble rather than with the card beneath it: a finger
 * on it, or any press on it. A finger that pressed it and has stayed there is still one when
 * the bubble moves off from under it. While the bubble is still where the finger pressed, it is
 * the finger that slid off, and it touches what it slides onto. A mouse that only hovers is not
 * one: its hover passes through.
 */
export function isMovingCalloutContact(event: PointerEvent): boolean {
  if (event.pointerType === "mouse" && event.type !== "pointerdown") return false;
  if (isOnMovingCallout(event.clientX, event.clientY)) return true;
  const press = swallowed.get(event.pointerId);
  return press?.down === true && hasRested(press, event) && !isOnCallout(press.clientX, press.clientY);
}
