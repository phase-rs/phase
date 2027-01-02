import type { GameAction, ObjectIncarnationRef } from "../adapter/types.ts";
import { measureSurface } from "../components/animation/cardVfx/cardAnchors.ts";
import { permanentOf } from "../components/board/permanentOf.ts";
import { carryOwnTouch, carryPictures, isPressCancel, onConsumedEnd, picturedData, seatReplayOf, touchOrigin } from "../components/board/seatActivation.ts";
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

/** Carried by marker details panels, which do not interrupt touches on the board. */
export const MARKER_LIST_ATTRIBUTE = "data-marker-list";
const MARKER_LIST_SELECTOR = `[${MARKER_LIST_ATTRIBUTE}]`;

/**
 * How long a marker's hover list stays open once the pointer is on neither the marker nor
 * the list: the time the pointer has to cross the strip of card between the two.
 */
export const MARKER_LIST_GRACE_MS = 120;

/**
 * Carried by the status-pill trigger on the card's bottom edge. Its inboard
 * portion is part of the card face; anything beyond the edge is not.
 */
export const STATUS_BADGE_ATTRIBUTE = "data-status-badge";

/** The touchable object each pointer is currently over, if any. */
const overByPointer = new Map<number, ObjectIncarnationRef | null>();

/** One stay of a pointer on one card of a seat's still picture, from its first press there. */
interface PictureContact {
  /** The picture it was made on: another one, made later, can show the card at another place. */
  picture: Element;
  /** The touchable object the picture shows where it pressed. */
  shown: ObjectIncarnationRef | null;
  /** Whether this stay has been reported as a touch, on the live card or by a replayed press. */
  counted: boolean;
  /** Whether the pointer has since lifted, left the window or moved off that card. */
  left: boolean;
  /** The live card a replayed press reached, which can lie where the picture shows none. */
  reached: HTMLElement | null;
}

/** The contact each pointer is in on a seat's still picture, if it has pressed there. */
const pictureContacts = new Map<number, PictureContact>();
/** The contact each press on a picture belongs to: a seat replays its presses late, one by one. */
const contactOfPress = new WeakMap<Event, PictureContact>();

function leavePictureContact(pointerId: number): void {
  const contact = pictureContacts.get(pointerId);
  if (!contact) return;
  contact.left = true;
  pictureContacts.delete(pointerId);
}

/** The pointer's contact on the picture that `element` is in. One from any other picture is over. */
function contactOn(pointerId: number, element: Element): PictureContact | undefined {
  const contact = pictureContacts.get(pointerId);
  if (contact && contact.picture !== pictureOf(element)) {
    leavePictureContact(pointerId);
    return undefined;
  }
  return contact;
}

/**
 * Where a pointer last was. The screen point follows the player's hand: moving
 * the window changes a mouse's client point while the hand stays still.
 */
interface PointerPoint {
  screenX: number;
  screenY: number;
  clientX: number;
  clientY: number;
  /** Whether a seat's still picture was there. */
  onPicture: boolean;
}

/**
 * Each pointer's last position; for a mouse, only once it has proved motion.
 * `null` once the pointer has left the window: wherever it comes back, it has moved.
 */
const positionByPointer = new Map<number, PointerPoint | null>();

/** The mice that the card they are on has slid out from under, or been covered, by what the browser last reported. */
const slidOff = new Set<number>();

function pictureOf(element: Element | null | undefined): Element | null {
  return element?.closest("[data-seat-hold]") ?? null;
}

function isOnPicture(element: Element | null | undefined): boolean {
  return pictureOf(element) !== null;
}

/** `element`, or what a marker list there lies over: the list does not interrupt touches on the board. */
function behindMarkerList(element: Element | null, clientX: number, clientY: number): Element | null {
  if (!element?.closest(MARKER_LIST_SELECTOR)) return element;
  return document.elementsFromPoint?.(clientX, clientY).find((hit) => !hit.closest(MARKER_LIST_SELECTOR)) ?? null;
}

/** The element under the pointer at this event. */
function elementAt(event: PointerEvent): Element | null {
  const hit = document.elementFromPoint?.(event.clientX, event.clientY) ?? targetOf(event);
  return behindMarkerList(hit, event.clientX, event.clientY);
}

function targetOf(event: PointerEvent): Element | null {
  return event.target instanceof Element ? event.target : null;
}

/**
 * Records where the pointer is, over a seat's still picture too: when the picture goes, the
 * card shown at a still mouse's point was put there by the page, not by the mouse.
 */
function rememberPosition(event: PointerEvent, element: Element | null): void {
  const { screenX, screenY, clientX, clientY } = event;
  positionByPointer.set(event.pointerId, { screenX, screenY, clientX, clientY, onPicture: isOnPicture(element) });
}

/** Whether `event` is at the screen point already remembered for its pointer. */
function isSamePoint(event: PointerEvent): boolean {
  const last = positionByPointer.get(event.pointerId);
  return last != null && last.screenX === event.screenX && last.screenY === event.screenY;
}

function isSameObject(a: ObjectIncarnationRef | null | undefined, b: ObjectIncarnationRef | null | undefined): boolean {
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
 * Whether the bubble a mouse had moved onto has left it: that uncovers the card, unlike a card
 * sliding in. A window that moves under the mouse takes it to another client point.
 */
function calloutUncovered({ pointerId, clientX, clientY }: PointerEvent): boolean {
  const rest = restByPointer.get(pointerId);
  return rest?.onCallout === true && rest.x === clientX && rest.y === clientY && !isCalloutAt(clientX, clientY);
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
  restByPointer.set(pointerId, { x, y, onCallout, landedOnCallout: onCallout && pointerType === "touch" && (rest?.landedOnCallout ?? true) });
  return false;
}

/**
 * Pointer `pointerId` is now over touchable `target` (or over none). Entering
 * a touchable object is one touch; staying on it is not another. A press on
 * that exact card can continue through its own applied touch's decision
 * change. A mouse event that proves no motion never reaches here.
 */
function pointerOverTouchable(pointerId: number, target: ObjectIncarnationRef | null): void {
  if (isSameObject(overByPointer.get(pointerId), target)) return;
  overByPointer.set(pointerId, target);
  if (target !== null) sendTouch(pointerId, target);
}

/** Reports one touch of `target` to the engine. */
function sendTouch(pointerId: number, target: ObjectIncarnationRef): void {
  const action: GameAction = {
    type: "UnAction",
    data: { action: { type: "TouchObject", data: { target } } },
  };
  const origin = touchOrigin();
  void dispatchActionWithOutcome(action).then((outcome) => {
    if (outcome.status === "applied") {
      carryOwnTouch(pointerId, target);
      carryPictures(target, origin);
    }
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
 * A count belongs to the face `permanentOf` names; a fan count to none.
 */
function touchableAt(
  element: Element | null | undefined,
  clientX?: number,
  clientY?: number,
): ObjectIncarnationRef | null {
  if (element?.closest(`[${ATTACHMENT_CONTROL_ATTRIBUTE}]`)) return null;
  const card = permanentOf(element);
  if (!card) return null;
  if (clientX !== undefined && clientY !== undefined) {
    if (card instanceof HTMLElement && !cardFaceContainsPoint(card, clientX, clientY)) {
      return null;
    }
  } else if (element?.closest(`[${KEYWORD_BADGE_ATTRIBUTE}], [${STATUS_BADGE_ATTRIBUTE}]`)) {
    return null;
  }
  return markedObject((name) => card.getAttribute(name));
}

/** The object a card's attributes mark as touchable, if they do. */
function markedObject(attribute: (name: string) => string | null | undefined): ObjectIncarnationRef | null {
  const marked = attribute(UN_TOUCH_ATTRIBUTE);
  if (marked == null) return null;
  const objectId = Number(marked);
  if (!Number.isInteger(objectId)) return null;
  const markedIncarnation = attribute(UN_TOUCH_INCARNATION_ATTRIBUTE);
  const incarnation = markedIncarnation != null ? Number(markedIncarnation) : 0;
  return { object_id: objectId, incarnation };
}

/**
 * The touchable object a seat's still picture shows at `element`, by what the seat was when the
 * picture was made and by where the picture draws it: `null` for none there, `undefined` when
 * what the element shows is not known. It follows `touchableAt`.
 */
function touchableShown(element: Element, clientX: number, clientY: number): ObjectIncarnationRef | null | undefined {
  if (!picturedData(element)) return undefined;
  const card = permanentOf(element, (node, name) => picturedData(node)?.get(name));
  if (!card || !cardFaceContainsPoint(card, clientX, clientY)) return null;
  for (let node: Element | null = element; node && node !== card; node = node.parentElement) {
    if (picturedData(node)?.has(ATTACHMENT_CONTROL_ATTRIBUTE)) return null;
  }
  return markedObject((name) => picturedData(card)?.get(name));
}

/** Whether the picture shows a control there that is part of no card: a fan's count or an attachment control. */
function showsControlOfNoCard(element: Element): boolean {
  for (let node: Element | null = element; node; node = node.parentElement) {
    const data = picturedData(node);
    if (data?.has(ATTACHMENT_CONTROL_ATTRIBUTE) || data?.get("data-permanent-count") === "fan") return true;
  }
  return false;
}

/** The touchable object at `element`, in the seat itself or in its still picture. */
function touchableSeen(element: Element | null, clientX: number, clientY: number): ObjectIncarnationRef | null | undefined {
  return element && isOnPicture(element) ? touchableShown(element, clientX, clientY) : touchableAt(element, clientX, clientY);
}

/**
 * Updates the pointer's entry for a hit at an element and its coordinates.
 * A seat's still picture covers the card without the pointer leaving it, so a
 * hit where the picture shows that same card changes nothing. Anywhere else on
 * the picture the pointer has left its card, but it enters none: only the live
 * card, or a press the seat replays onto it, is touched.
 */
function pointerOverHit(
  pointerId: number,
  element: Element | null,
  clientX: number,
  clientY: number,
): void {
  if (element && isOnPicture(element)) {
    const shown = touchableShown(element, clientX, clientY);
    if (shown === undefined) return;
    const contact = contactOn(pointerId, element);
    const reached = contact?.reached;
    if (shown === null && reached && !showsControlOfNoCard(element) && cardFaceContainsPoint(reached, clientX, clientY)) return;
    if (!isSameObject(overByPointer.get(pointerId), shown)) overByPointer.set(pointerId, null);
    if (!isSameObject(contact?.shown, shown)) leavePictureContact(pointerId);
    return;
  }
  const target = touchableAt(element, clientX, clientY);
  // Straight from the card in the picture onto the live one is one contact, reported here.
  const contact = pictureContacts.get(pointerId);
  if (contact && target && isSameObject(contact.shown, target)) contact.counted = true;
  leavePictureContact(pointerId);
  pointerOverTouchable(pointerId, target);
}

/**
 * Notes whether a still mouse has its card under it: the page can slide the card away, and back.
 * The window can move too, and with it the client point where the mouse stands.
 */
function noteStillMouse(event: PointerEvent, element: Element | null): void {
  rememberPosition(event, element);
  const entry = overByPointer.get(event.pointerId);
  const seen = touchableSeen(element, event.clientX, event.clientY);
  if (!entry || seen === undefined) return;
  if (isSameObject(seen, entry)) slidOff.delete(event.pointerId);
  else slidOff.add(event.pointerId);
}

/**
 * Ends the contact of a pointer that moves back onto a card that had slid out from under it. If
 * the card is back where the pointer stood, with nothing over it there, the pointer never left
 * it. A card can slide unreported around the time a seat's still picture is up, so a move on the
 * picture, and the first one after it, is always checked. A press on that same picture has
 * already settled which card the pointer is on, and the picture does not move.
 */
function endSlidContact(event: PointerEvent, element: Element | null): void {
  const { pointerId } = event;
  const entry = overByPointer.get(pointerId);
  const last = positionByPointer.get(pointerId);
  const hasSlid = slidOff.delete(pointerId);
  if (!entry || !last || (!hasSlid && !last.onPicture && !isOnPicture(element))) return;
  if (element && isOnPicture(element) && contactOn(pointerId, element)) return;
  const hit = document.elementFromPoint?.(last.clientX, last.clientY);
  const there = hit ? behindMarkerList(hit, last.clientX, last.clientY) : element;
  const seen = touchableSeen(there, last.clientX, last.clientY);
  if (seen !== undefined && !isSameObject(seen, entry)) overByPointer.set(pointerId, null);
}

/**
 * A finger landing, or a mouse that has proved motion, reports the card it is
 * now on through `pointerOverHit`, so one entry is never counted twice. A mouse
 * pointerover at its remembered screen point is the page moving under a still
 * mouse and changes nothing. While a press has the mouse captured, the event names
 * the capturing element, so the point itself is tested. Before any point is known, a mouse pointerover
 * proves no motion either: it does nothing and is not remembered.
 */
function onPointerOver(event: PointerEvent): void {
  const element = event.pointerType === "mouse" ? elementAt(event) : behindMarkerList(targetOf(event), event.clientX, event.clientY);
  if (event.pointerType === "mouse") {
    if (!positionByPointer.has(event.pointerId)) return;
    if (isSamePoint(event) && !calloutUncovered(event)) return noteStillMouse(event, element);
  }
  if (calloutMovedAt(event)) return rememberPosition(event, element);
  endSlidContact(event, element);
  rememberPosition(event, element);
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
  if (event.pointerType === "mouse" && isSamePoint(event) && !calloutUncovered(event)) return noteStillMouse(event, element);
  if (calloutMovedAt(event)) return rememberPosition(event, element);
  endSlidContact(event, element);
  rememberPosition(event, element);
  pointerOverHit(event.pointerId, element, event.clientX, event.clientY);
}

/**
 * A mouse press resolves the card at the press, whatever screen point was
 * remembered, and remembers that point: pressing is the player's own action,
 * not the page moving. Pressing the card already entered is not a second
 * touch; a press on a different card that slid under the pointer is its first.
 * A press on a seat's still picture waits for the seat to replay it.
 */
function onPointerDown(event: PointerEvent): void {
  const { pointerId } = event;
  const element = targetOf(event);
  if (event.pointerType === "mouse") {
    const pressed = behindMarkerList(element, event.clientX, event.clientY);
    if (!isOnPicture(pressed)) slidOff.delete(pointerId);
    rememberPosition(event, pressed);
    pointerOverHit(pointerId, pressed, event.clientX, event.clientY);
  }
  const picture = pictureOf(element);
  if (!element || !picture) return;
  let contact = contactOn(pointerId, element);
  if (!contact) {
    const shown = touchableShown(element, event.clientX, event.clientY) ?? null;
    contact = { picture, shown, counted: shown !== null && isSameObject(overByPointer.get(pointerId), shown), left: false, reached: null };
    pictureContacts.set(pointerId, contact);
  }
  contactOfPress.set(event, contact);
}

/**
 * A press the seat replays from its still picture touches the live card it reaches, once for
 * the contact it belongs to. It comes late, so it never replaces what the pointer has done
 * since: the card counts as entered only if the pointer has not left it. Otherwise coming
 * back is a new touch.
 */
function onReplayedPress(event: PointerEvent, original: Event): void {
  const contact = contactOfPress.get(original);
  const target = touchableAt(targetOf(event), event.clientX, event.clientY);
  if (!contact || contact.counted || target === null) return;
  contact.counted = true;
  if (!contact.left) {
    contact.shown = target;
    contact.reached = permanentOf(targetOf(event));
    overByPointer.set(event.pointerId, target);
  }
  sendTouch(event.pointerId, target);
}

/** A pointer that left the window is over nothing; coming back is a new entry. */
function onPointerOut(event: PointerEvent): void {
  if (event.relatedTarget !== null) return;
  leavePictureContact(event.pointerId);
  slidOff.delete(event.pointerId);
  pointerOverTouchable(event.pointerId, null);
  positionByPointer.set(event.pointerId, null);
  restByPointer.delete(event.pointerId);
}

/** A lifted finger stops touching; its next contact is a new touch. */
function onPointerEnd(event: PointerEvent): void {
  if (event.pointerType !== "touch" || isPressCancel(event)) return;
  leavePictureContact(event.pointerId);
  overByPointer.delete(event.pointerId);
  positionByPointer.delete(event.pointerId);
  restByPointer.delete(event.pointerId);
}

const listeners: [string, (event: PointerEvent) => void][] = [
  ["pointerover", onPointerOver],
  ["pointermove", onPointerMove],
  ["pointerdown", onPointerDown],
  ["pointerout", onPointerOut],
  ["pointerup", onPointerEnd],
  ["pointercancel", onPointerEnd],
];

/** Of what a seat replays, only the press is news: the rest was heard on the picture as it happened. */
function trackPointer(event: Event): void {
  const pointer = event as PointerEvent;
  const original = seatReplayOf(event);
  if (original) {
    if (event.type === "pointerdown") onReplayedPress(pointer, original);
    return;
  }
  for (const [type, listener] of listeners) if (type === event.type) listener(pointer);
}

let listenerHolders = 0;
/** Stops hearing about finger ends the press guard consumes at window capture. */
let consumedEnd: AbortController | undefined;

/**
 * Track touches while at least one touchable card is mounted. Returns the
 * release function for a `useEffect` cleanup.
 */
export function retainTouchTracking(): () => void {
  if (listenerHolders === 0) {
    for (const [type] of listeners) {
      document.addEventListener(type, trackPointer, { capture: true, passive: true });
    }
    consumedEnd = new AbortController();
    onConsumedEnd((event) => onPointerEnd(event as PointerEvent), consumedEnd.signal);
  }
  listenerHolders += 1;
  let released = false;
  return () => {
    if (released) return;
    released = true;
    listenerHolders -= 1;
    if (listenerHolders > 0) return;
    for (const [type] of listeners) {
      document.removeEventListener(type, trackPointer, { capture: true });
    }
    consumedEnd?.abort();
    consumedEnd = undefined;
    overByPointer.clear();
    positionByPointer.clear();
    restByPointer.clear();
    pictureContacts.clear();
    slidOff.clear();
  };
}
