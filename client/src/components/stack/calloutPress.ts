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
 * What of a moving bubble is the topmost thing painted at this point, if any. Hit testing decides,
 * with the bubble taking the pointer for the length of the test: this also respects its
 * rounded corners, a hidden bubble and a menu drawn over it, with no geometry of our own.
 */
export function movingCalloutAt(clientX: number, clientY: number): Element | null {
  for (const { current: bubble } of movingCallouts) {
    if (!bubble) continue;
    const previous = bubble.style.pointerEvents;
    bubble.style.pointerEvents = "auto";
    try {
      const hit = document.elementFromPoint(clientX, clientY);
      if (hit && bubble.contains(hit)) return hit;
    } finally {
      bubble.style.pointerEvents = previous;
    }
  }
  return null;
}

/** What of a bubble, moving or at rest, is the topmost thing painted at this point, if any. */
function calloutAt(clientX: number, clientY: number): Element | null {
  const moving = movingCalloutAt(clientX, clientY);
  if (moving) return moving;
  const hit = document.elementFromPoint?.(clientX, clientY);
  return hit?.closest("[data-stack-callout]") ? hit : null;
}

/** Whether a moving bubble is the topmost thing painted at this point. */
export function isOnMovingCallout(clientX: number, clientY: number): boolean {
  return movingCalloutAt(clientX, clientY) !== null;
}

/**
 * Any pointer's press while a swallowed one is remembered. As in the seat's press guard
 * (seatActivation.ts), an event that does not name its pointer goes to the press that can
 * have sent it, and a released press is forgotten once nothing more of it is to come.
 */
interface Press {
  id: number;
  /** Whether it landed on a moving bubble, so that its events stop here. */
  swallowed: boolean;
  /** What was under it, or under the bubble it landed on: its click goes there. */
  target: EventTarget | null;
  /** The bubble's own control that a swallowed press landed on. */
  control: HTMLElement | null;
  /** Whether that control was still under the pointer when it let go. */
  releasedOnControl: boolean;
  /** Where it was pressed, then where it was let go: its click and context menu come there. */
  clientX: number;
  clientY: number;
  /** Only the main button's press, 0, ends in a click. */
  button: number;
  /** A right-click, a Mac's control-click or a finger's long press opens a context menu. */
  opensMenu: boolean;
  isFinger: boolean;
  down: boolean;
  /** Whether it has been dragged away from where it was pressed, even if it is back there. */
  slid: boolean;
  clicked: boolean;
  menuSent: boolean;
  /** Called off: what the browser sends without naming a pointer is no longer its own. */
  cancelled: boolean;
  /** Its place in the order of the presses. */
  order: number;
  releasedAt: number;
  expiry: number;
}

/** By pointer, in the order they were let go after those still down. */
const presses = new Map<number, Press>();
let pressCount = 0;
/** Whether a key has just asked for a context menu: the next one is the keyboard's. */
let menuKeyPressed = false;
let listening: AbortController | null = null;

/** How long after a release its click can come. */
const LATE_CLICK_MS = 1000;
/** A mouse's click follows its release at once; only a finger's can be late. */
const MOUSE_CLICK_MS = 20;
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

/** Whether `press` can have sent an event of this type that does not name its pointer. */
function canSend(press: Press, type: string): boolean {
  if (press.cancelled) return false;
  switch (type) {
    case "mousedown": return !press.clicked;
    case "click": return press.button === 0 && !press.down && !press.clicked;
    case "auxclick": return press.button !== 0 && !press.down;
    case "dblclick": return press.clicked;
    default: return press.opensMenu && !press.menuSent;
  }
}

/** The press this event belongs to, if it is one of those remembered. */
function pressOf(event: MouseEvent): Press | undefined {
  // A click with detail 0 is the keyboard's (Enter/Space).
  if (event.type === "click" && event.detail === 0) return undefined;
  if (event.type === "contextmenu" && menuKeyPressed) return undefined;
  if ("pointerId" in event) return presses.get((event as PointerEvent).pointerId);
  const candidates = [...presses.values()].filter((press) => canSend(press, event.type) && isWithin(SAME_PLACE_PX, press, event));
  // A mousedown follows the latest press at once. Late clicks can come in any order: each goes
  // to what its press was on. On one target, a click just after a mouse's release is the
  // mouse's, and fingers' clicks come in the order of their releases. A menu says whether a button asked for it or a finger's long press did.
  if (event.type === "mousedown") return candidates.at(-1);
  if (event.type === "contextmenu") {
    const byButton = event.button === 2 || event.ctrlKey;
    // The latest press of its kind asked for it, and of those the one on its target.
    const score = (press: Press) => [press.isFinger !== byButton, press.target === event.target].map(Number);
    return candidates.sort((a, b) => {
      const [kindA, targetA] = score(a);
      const [kindB, targetB] = score(b);
      return kindB - kindA || targetB - targetA || b.order - a.order;
    })[0];
  }
  const onTarget = candidates.filter(({ target }) => target === event.target);
  const pool = onTarget.length ? onTarget : candidates;
  return pool.find((press) => !press.isFinger && event.timeStamp - press.releasedAt <= MOUSE_CLICK_MS) ?? pool[0];
}

function forget(press: Press) {
  window.clearTimeout(press.expiry);
  if (presses.get(press.id) === press) presses.delete(press.id);
  if ([...presses.values()].some(({ swallowed }) => swallowed)) return;
  for (const other of presses.values()) window.clearTimeout(other.expiry);
  presses.clear();
  menuKeyPressed = false;
  listening?.abort();
  listening = null;
}

function remember(event: PointerEvent, swallowed: boolean, control: HTMLElement | null = null) {
  const { pointerId: id, clientX, clientY, button, pointerType, ctrlKey } = event;
  const isFinger = pointerType === "touch";
  presses.set(id, {
    id, swallowed, target: event.target, control, releasedOnControl: false, clientX, clientY, button, opensMenu: button === 2 || ctrlKey || isFinger, isFinger,
    down: true, slid: false, clicked: false, menuSent: false, cancelled: false, order: pressCount += 1, releasedAt: 0, expiry: 0,
  });
}

function listen() {
  if (listening) return;
  listening = new AbortController();
  const options = { capture: true, signal: listening.signal };
  window.addEventListener("pointerdown", (event) => {
    menuKeyPressed = false;
    // A pointer's next press begins a new interaction.
    const before = presses.get(event.pointerId);
    if (before) forget(before);
    if (listening) remember(event, false);
  }, options);
  const letGo = (event: PointerEvent) => {
    // A pointer that was down before any press was swallowed is remembered from its release.
    if (!presses.has(event.pointerId)) remember(event, false);
    const press = presses.get(event.pointerId)!;
    if (!press.down) return;
    press.down = false;
    press.releasedAt = event.timeStamp;
    if (event.type === "pointercancel") press.cancelled = true;
    else [press.clientX, press.clientY] = [event.clientX, event.clientY];
    press.releasedOnControl = press.control?.contains(calloutAt(event.clientX, event.clientY)) ?? false;
    presses.delete(press.id);
    presses.set(press.id, press);
    press.expiry = window.setTimeout(() => forget(press), LATE_CLICK_MS);
  };
  window.addEventListener("pointermove", (event) => {
    const press = presses.get(event.pointerId);
    if (press?.down && !isWithin(RESTING_PX, press, event)) press.slid = true;
  }, options);
  window.addEventListener("pointerup", letGo, options);
  window.addEventListener("pointercancel", letGo, options);
  window.addEventListener("keydown", (event) => {
    if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) menuKeyPressed = true;
  }, options);
  const stop = (event: MouseEvent) => {
    const press = pressOf(event);
    if (event.type === "contextmenu") menuKeyPressed = false;
    if (!press) return;
    if (event.type === "click") press.clicked = true;
    if (event.type === "contextmenu") press.menuSent = true;
    if (!press.swallowed) return;
    event.preventDefault();
    event.stopPropagation();
    // The bubble took no pointer, so the browser aimed this click at what is beneath it. As on
    // any button, the release has to be on the control too: the bubble can have moved it away.
    if (event.type !== "click" || !press.control?.isConnected || !press.releasedOnControl) return;
    press.control.focus({ preventScroll: true });
    press.control.click();
  };
  for (const type of ["mousedown", "click", "auxclick", "dblclick", "contextmenu"] as const) {
    window.addEventListener(type, stop, options);
  }
}

/**
 * Swallows a press that landed on a moving bubble, with its own click and context menu; every
 * other pointer's, and the keyboard's, still arrive. The press stops here, at the document in
 * the capture phase, so React's root and the board never see it, while the app's window and
 * document listeners (which close menus) still do. Some menus close on `mousedown`, which the
 * browser no longer sends for this press, so the document is told of it here. A press on a
 * control of the bubble's own still works it: its click goes there.
 */
export function swallowPress(event: PointerEvent): void {
  event.preventDefault();
  event.stopPropagation();
  const { clientX, clientY, button } = event;
  const control = movingCalloutAt(clientX, clientY)?.closest<HTMLElement>('a, button, [role="button"]') ?? null;
  document.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, clientX, clientY, button }));
  remember(event, true, control);
  menuKeyPressed = false;
  listen();
}

/**
 * Whether this contact is with a moving bubble rather than with the card beneath it: a finger
 * on it, or any press on it. A finger that pressed it and has stayed there is still one when
 * the bubble moves off from under it. While the bubble is still where the finger pressed, it is
 * the finger that slid off, and it touches what it slides onto. A mouse is one too: its hover
 * passes through to the card beneath, to keep a preview, but it does not touch that card.
 */
export function isMovingCalloutContact(event: PointerEvent): boolean {
  if (isOnMovingCallout(event.clientX, event.clientY)) return true;
  const press = presses.get(event.pointerId);
  return press?.swallowed === true && press.down && !press.slid && isWithin(RESTING_PX, press, event)
    && !calloutAt(press.clientX, press.clientY);
}

/** Whether a finger is on a bubble that has come to rest, by where it is and not by the event's target. */
export function isSettledCalloutContact(event: PointerEvent): boolean {
  return event.pointerType !== "mouse" && calloutAt(event.clientX, event.clientY) !== null;
}

/**
 * Whether a bubble has slid over a pointer that rests, last seen at `from` with no bubble
 * there and now under one, which may have come to rest since: the bubble covers that point as
 * well, and the pointer has not slid.
 */
export function hasCalloutCome(from: ClientPoint, now: ClientPoint): boolean {
  return isWithin(RESTING_PX, from, now) && calloutAt(from.clientX, from.clientY) !== null;
}
