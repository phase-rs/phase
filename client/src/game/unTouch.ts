import type { GameAction, ObjectIncarnationRef } from "../adapter/types.ts";
import { measureSurface } from "../components/animation/cardVfx/cardAnchors.ts";
import { carryOwnTouch, isPressCancel, onConsumedEnd } from "../components/board/seatActivation.ts";
import { dispatchActionWithOutcome, reportActionError } from "./dispatch.ts";

/**
 * Carried by a permanent while the local player's pointer entering it would be
 * reported to the engine as an Un-card touch (`UnAction::TouchObject`). The
 * engine decides which objects are touchable (`un_actions.touchable`); the card
 * only marks itself so the hit-test below can find it.
 */
export const UN_TOUCH_ATTRIBUTE = "data-un-touch-object-id";

/**
 * Carried alongside `UN_TOUCH_ATTRIBUTE` to pin the permanent to its exact
 * incarnation (CR 400.7).
 */
export const UN_TOUCH_INCARNATION_ATTRIBUTE = "data-un-touch-incarnation";

/**
 * Carried by an attachment control (e.g. collapsed-count or fan button) rendered
 * within a permanent's DOM tree but outside its physical card face.
 */
export const ATTACHMENT_CONTROL_ATTRIBUTE = "data-attachment-control";

/**
 * Carried by a keyword badge (e.g. trample, flying) rendered in the keyword
 * strip that straddles the card's top-left edge. The overhanging portion is
 * outside the card face and must not register as a touch on the host.
 */
export const KEYWORD_BADGE_ATTRIBUTE = "data-keyword-badge";

/** Carried by every rendered permanent, touchable or not. */
const PERMANENT_CARD_ATTRIBUTE = "data-permanent-card";

/** The touchable object each pointer is currently over, if any. */
const overByPointer = new Map<number, ObjectIncarnationRef | null>();

interface ScreenPoint {
  screenX: number;
  screenY: number;
}

/**
 * The last screen point seen for each mouse pointer that has proved motion.
 * Kept in screen coordinates because they follow the player's hand: moving the
 * window changes the pointer's client point while the hand stays still. `null`
 * once the pointer has left the window: wherever it comes back, it has moved.
 */
const mousePointByPointer = new Map<number, ScreenPoint | null>();

/** The element under the pointer at this event. */
function elementAt(event: PointerEvent): Element | null {
  const hit = document.elementFromPoint?.(event.clientX, event.clientY);
  if (hit) return hit;
  return event.target instanceof Element ? event.target : null;
}

/**
 * Records a mouse event's screen point, over a seat's still picture too: when the picture goes,
 * the card shown at that point was put there by the page, not by the mouse.
 */
function rememberMousePoint(event: PointerEvent): void {
  mousePointByPointer.set(event.pointerId, { screenX: event.screenX, screenY: event.screenY });
}

/** Whether `event` is a mouse event at the screen point already remembered for its pointer. */
function isSameMousePoint(event: PointerEvent): boolean {
  const point = mousePointByPointer.get(event.pointerId);
  return point != null && point.screenX === event.screenX && point.screenY === event.screenY;
}

/**
 * Pointer `pointerId` is now over touchable `target` (or over none). Entering
 * a touchable object is one touch; staying on it is not another. A press on
 * that exact card can continue through its own applied touch's decision
 * change. A mouse event that proves no motion never reaches here.
 */
function pointerOverTouchable(pointerId: number, target: ObjectIncarnationRef | null): void {
  const current = overByPointer.get(pointerId) ?? null;
  if (current?.object_id === target?.object_id && current?.incarnation === target?.incarnation) return;
  overByPointer.set(pointerId, target);
  if (target === null) return;
  const action: GameAction = {
    type: "UnAction",
    data: { action: { type: "TouchObject", data: { target } } },
  };
  void dispatchActionWithOutcome(action).then((outcome) => {
    if (outcome.status === "applied") carryOwnTouch(pointerId, target);
    if (outcome.status === "refused") reportActionError(outcome.error, action);
  });
}

/**
 * Whether (clientX, clientY) lies within the card's physical face, accounting
 * for any tap rotation (e.g. 17° or 90°) or CSS transforms applied to it or its
 * ancestors. Elements rendered inside the card's DOM tree but outside its face
 * (such as the overhanging portion of a keyword badge) return false.
 */
export function cardFaceContainsPoint(
  card: HTMLElement,
  clientX: number,
  clientY: number,
): boolean {
  const rect = card.getBoundingClientRect();
  const { pose } = measureSurface(card, new DOMRect(0, 0, 0, 0));

  const angleDeg = pose.angleDeg;
  const angleRad = (angleDeg * Math.PI) / 180;
  const cos = Math.cos(angleRad);
  const sin = Math.sin(angleRad);

  let w = pose.w;
  let h = pose.h;
  if (w <= 0 || h <= 0) {
    const absCos = Math.abs(cos);
    const absSin = Math.abs(sin);
    if (absSin < 0.001) {
      w = rect.width;
      h = rect.height;
    } else if (absCos < 0.001) {
      w = rect.height;
      h = rect.width;
    } else {
      const denom = absCos * absCos - absSin * absSin;
      if (Math.abs(denom) > 0.01) {
        w = (rect.width * absCos - rect.height * absSin) / denom;
        h = (rect.height * absCos - rect.width * absSin) / denom;
      } else {
        w = rect.width;
        h = rect.height;
      }
    }
  }

  const cx = pose.x;
  const cy = pose.y;
  const dx = clientX - cx;
  const dy = clientY - cy;

  // Rotate inverse: (u, v) in card's unrotated local coordinates centered at (0, 0)
  const u = dx * cos + dy * sin;
  const v = -dx * sin + dy * cos;

  const halfW = w / 2;
  const halfH = h / 2;
  return Math.abs(u) <= halfW && Math.abs(v) <= halfH;
}

/**
 * The touchable object at `element` with pointer coordinates `clientX`/`clientY`:
 * the innermost permanent containing it, if that permanent is marked touchable
 * AND the pointer is within the card's physical face. An attachment is
 * rendered inside its host's element but is its own card, so a pointer on an
 * attachment's exposed edge touches the attachment, never the host beneath it.
 * An attachment control (such as the collapsed `+N` button or the attachment fan
 * button) is outside the host's touch region. A keyword badge in the keyword
 * strip straddles the card's top-left edge; its overhanging portion is outside
 * the card face and must not register as a touch on the host, but its inboard
 * portion IS part of the card face.
 */
function touchableAt(
  element: Element | null | undefined,
  clientX?: number,
  clientY?: number,
): ObjectIncarnationRef | null {
  if (element?.closest(`[${ATTACHMENT_CONTROL_ATTRIBUTE}]`)) return null;
  const card = element?.closest(`[${PERMANENT_CARD_ATTRIBUTE}]`);
  if (!card) return null;
  if (clientX !== undefined && clientY !== undefined) {
    if (card instanceof HTMLElement && !cardFaceContainsPoint(card, clientX, clientY)) {
      return null;
    }
  } else if (element?.closest(`[${KEYWORD_BADGE_ATTRIBUTE}]`)) {
    return null;
  }
  const marked = card?.getAttribute(UN_TOUCH_ATTRIBUTE);
  if (marked == null) return null;
  const objectId = Number(marked);
  if (!Number.isInteger(objectId)) return null;
  const markedIncarnation = card?.getAttribute(UN_TOUCH_INCARNATION_ATTRIBUTE);
  const incarnation = markedIncarnation != null ? Number(markedIncarnation) : 0;
  return { object_id: objectId, incarnation };
}

/**
 * Updates the pointer's entry for a hit at an element and its coordinates.
 * A hit inside a seat's still picture has not left the card underneath, so
 * the pointer keeps whatever entry it already had.
 */
function pointerOverHit(
  pointerId: number,
  element: Element | null | undefined,
  clientX?: number,
  clientY?: number,
): void {
  if (element?.closest("[data-seat-hold]")) return;
  pointerOverTouchable(pointerId, touchableAt(element, clientX, clientY));
}

/**
 * A finger landing, or a mouse that has proved motion, reports the card it is
 * now on through `pointerOverHit`, so one entry is never counted twice. A mouse
 * pointerover at its remembered screen point is the page moving under a still
 * mouse and changes nothing. Before any point is known, a mouse pointerover
 * proves no motion either: it does nothing and is not remembered.
 */
function onPointerOver(event: PointerEvent): void {
  const element = event.target as Element | null;
  if (event.pointerType === "mouse") {
    if (!mousePointByPointer.has(event.pointerId)) return;
    if (isSameMousePoint(event)) return;
    rememberMousePoint(event);
  }
  pointerOverHit(event.pointerId, element, event.clientX, event.clientY);
}

/**
 * Pointer motion updates touch state across elements and coordinates:
 * - A hovering mouse crossing within an element that straddles the card edge
 *   (such as a keyword badge) moves coordinates without firing a new
 *   `pointerover` event.
 * - A pressed pointer may be captured — by `useLongPress` on the card it went
 *   down on, or implicitly by the browser for a finger — and reports crossings
 *   only against the capturing element.
 * - A mouse move at its remembered screen point is the page moving under a
 *   still mouse, so it changes nothing.
 * Both routes hit-test pointer moves against the card boundary.
 */
function onPointerMove(event: PointerEvent): void {
  const element = elementAt(event);
  if (event.pointerType === "mouse") {
    if (isSameMousePoint(event)) return;
    rememberMousePoint(event);
  }
  pointerOverHit(event.pointerId, element, event.clientX, event.clientY);
}

/**
 * A mouse press resolves the card at the press, whatever screen point was
 * remembered, and remembers that point: pressing is the player's own action,
 * not the page moving. Pressing the card already entered is not a second
 * touch; a press on a different card that slid under the pointer is its first.
 * The press's own target is the card it reached: a seat replays a press on its
 * still picture to the live card while the picture still covers that card.
 */
function onPointerDown(event: PointerEvent): void {
  if (event.pointerType !== "mouse") return;
  const element = event.target instanceof Element ? event.target : null;
  rememberMousePoint(event);
  pointerOverHit(event.pointerId, element, event.clientX, event.clientY);
}

/** A pointer that left the window is over nothing; coming back is a new entry. */
function onPointerOut(event: PointerEvent): void {
  if (event.relatedTarget !== null) return;
  pointerOverTouchable(event.pointerId, null);
  if (event.pointerType === "mouse") mousePointByPointer.set(event.pointerId, null);
}

/** A lifted finger stops touching; its next contact is a new touch. */
function onPointerEnd(event: PointerEvent): void {
  if (event.pointerType !== "touch" || isPressCancel(event)) return;
  overByPointer.delete(event.pointerId);
}

const listeners: [string, (event: PointerEvent) => void][] = [
  ["pointerover", onPointerOver],
  ["pointermove", onPointerMove],
  ["pointerdown", onPointerDown],
  ["pointerout", onPointerOut],
  ["pointerup", onPointerEnd],
  ["pointercancel", onPointerEnd],
];

let listenerHolders = 0;
/** Stops hearing about finger ends the press guard consumes at window capture. */
let consumedEnd: AbortController | undefined;

/**
 * Track touches while at least one touchable card is mounted. Returns the
 * release function for a `useEffect` cleanup.
 */
export function retainTouchTracking(): () => void {
  if (listenerHolders === 0) {
    for (const [type, listener] of listeners) {
      document.addEventListener(type, listener as EventListener, { capture: true, passive: true });
    }
    consumedEnd = new AbortController();
    onConsumedEnd((event) => {
      const pointer = event as PointerEvent;
      if (pointer.pointerType === "touch" && !isPressCancel(event)) overByPointer.delete(pointer.pointerId);
    }, consumedEnd.signal);
  }
  listenerHolders += 1;
  let released = false;
  return () => {
    if (released) return;
    released = true;
    listenerHolders -= 1;
    if (listenerHolders > 0) return;
    for (const [type, listener] of listeners) {
      document.removeEventListener(type, listener as EventListener, { capture: true });
    }
    consumedEnd?.abort();
    consumedEnd = undefined;
    overByPointer.clear();
    mousePointByPointer.clear();
  };
}
