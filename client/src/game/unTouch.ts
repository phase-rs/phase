import type { GameAction, ObjectIncarnationRef } from "../adapter/types.ts";
import { measureSurface } from "../components/animation/cardVfx/cardAnchors.ts";
import { carryOwnTouch } from "../components/board/seatActivation.ts";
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

function isSameObject(a: ObjectIncarnationRef | null, b: ObjectIncarnationRef | null): boolean {
  return a?.object_id === b?.object_id && a?.incarnation === b?.incarnation;
}

/** How far a resting finger can wander, in px: it is never quite still. A mouse that moves has moved. */
const FINGER_REST_PX = 3;

/** Where each pointer last came to, whether the stack's bubble was there, and whether it is a finger that landed on it and has not left it. */
interface PointerRest { x: number; y: number; onCallout: boolean; landedOnCallout: boolean }
const restByPointer = new Map<number, PointerRest>();

function isCalloutAt(x: number, y: number): boolean {
  return document.elementFromPoint?.(x, y)?.closest("[data-stack-callout]") != null;
}

/** The touchable card at a point, whether or not the stack's bubble covers it there. */
function touchableUnderCallout(x: number, y: number): ObjectIncarnationRef | null {
  return touchableAt(document.elementsFromPoint?.(x, y).find((element) => !element.closest("[data-stack-callout]")), x, y);
}

/**
 * Whether the stack's bubble came over a resting pointer, or left a resting finger that had
 * landed on it, rather than the pointer moving. That changes nothing: a pointer that rests on its
 * card while the bubble slides over it and off again has touched it once, and a finger put down
 * on the bubble has not touched the card the bubble leaves bare. A finger that has crossed the
 * edge of a card's face, however little it moved, has not rested.
 */
function calloutMovedAt({ pointerId, pointerType, clientX: x, clientY: y }: PointerEvent): boolean {
  const onCallout = isCalloutAt(x, y);
  const rest = restByPointer.get(pointerId);
  const isResting = rest !== undefined && Math.hypot(x - rest.x, y - rest.y) <= (pointerType === "touch" ? FINGER_REST_PX : 0);
  if (rest && isResting && rest.onCallout !== onCallout && (onCallout || rest.landedOnCallout)
    && isCalloutAt(rest.x, rest.y) === onCallout
    && isSameObject(touchableUnderCallout(rest.x, rest.y), touchableUnderCallout(x, y))) return true;
  if (!isResting || rest?.onCallout !== onCallout) {
    restByPointer.set(pointerId, { x, y, onCallout, landedOnCallout: onCallout && pointerType === "touch" && (rest?.landedOnCallout ?? true) });
  }
  return false;
}

/**
 * Pointer `pointerId` is now over touchable `target` (or over none). Entering
 * a touchable object is one touch; staying on it is not another. A press on
 * that exact card can continue through its own applied touch's decision
 * change.
 */
function pointerOverTouchable(pointerId: number, target: ObjectIncarnationRef | null): void {
  const current = overByPointer.get(pointerId) ?? null;
  if (isSameObject(current, target)) return;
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
 * Every pointer crossing into an element — a mouse moving, or a finger landing
 * — reports the card it is now on. Both routes below resolve that card through
 * `touchableAt`, so one entry is never counted twice.
 */
function onPointerOver(event: PointerEvent): void {
  if (calloutMovedAt(event)) return;
  pointerOverTouchable(
    event.pointerId,
    touchableAt(event.target as Element | null, event.clientX, event.clientY),
  );
}

/**
 * Pointer motion updates touch state across elements and coordinates:
 * - A hovering mouse crossing within an element that straddles the card edge
 *   (such as a keyword badge) moves coordinates without firing a new
 *   `pointerover` event.
 * - A pressed pointer may be captured — by `useLongPress` on the card it went
 *   down on, or implicitly by the browser for a finger — and reports crossings
 *   only against the capturing element.
 * Both routes hit-test pointer moves against the card boundary.
 */
function onPointerMove(event: PointerEvent): void {
  if (calloutMovedAt(event)) return;
  const element =
    document.elementFromPoint?.(event.clientX, event.clientY) ??
    (event.target as Element | null);
  pointerOverTouchable(
    event.pointerId,
    touchableAt(element, event.clientX, event.clientY),
  );
}

/** A pointer that left the window is over nothing; coming back is a new entry. */
function onPointerOut(event: PointerEvent): void {
  if (event.relatedTarget !== null) return;
  restByPointer.delete(event.pointerId);
  pointerOverTouchable(event.pointerId, null);
}

/** A lifted finger stops touching; its next contact is a new touch. */
function onPointerEnd(event: PointerEvent): void {
  if (event.pointerType !== "touch") return;
  overByPointer.delete(event.pointerId);
  restByPointer.delete(event.pointerId);
}

const listeners: [string, (event: PointerEvent) => void][] = [
  ["pointerover", onPointerOver],
  ["pointermove", onPointerMove],
  ["pointerout", onPointerOut],
  ["pointerup", onPointerEnd],
  ["pointercancel", onPointerEnd],
];

let listenerHolders = 0;

/**
 * Track touches while at least one touchable card is mounted. Returns the
 * release function for a `useEffect` cleanup.
 */
export function retainTouchTracking(): () => void {
  if (listenerHolders === 0) {
    for (const [type, listener] of listeners) {
      document.addEventListener(type, listener as EventListener, { capture: true, passive: true });
    }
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
    overByPointer.clear();
    restByPointer.clear();
  };
}
