import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";

/** A pointer moving faster than this (a flick, not an approach) is on its way somewhere else. */
const PASSING_PX_PER_MS = 3;
/** No movement for this long (one frame) means the pointer has stopped; a slow arrival lifts at once. */
const STOPPED_MS = 16;

export interface RestingPointer { x: number; y: number }

interface Sample {
  x: number;
  y: number;
  time: number;
}

/** A tilted card leaves a corner of its slot bare at the foot. This is how deep,
 *  as a share of the slot's width: the drop of a 12 degree tilt's bottom corner. */
const FOOT_CORNER = 0.12;

function inFootCorner(card: Element, x: number, y: number) {
  // The slim hover layer also contains the portal patch. Measure the
  // moving slot, not the untransformed layer or its overlap width.
  const slot = card.querySelector("[data-carry-slot]");
  if (!slot && card.hasAttribute("data-hand-peek")) return false;
  const box = (slot ?? card).getBoundingClientRect();
  return x >= box.left && x <= box.right && y <= box.bottom && y >= box.bottom - box.width * FOOT_CORNER;
}

/** A corner keeps only its own pointer from lifting the card underneath. */
const cornerHolders = new Map<number, Element>();

/** Cards on their way to a new place in the hand, by owner, each with the timer of one that has landed
 *  until its place is drawn; the hovers waiting for them, and the drop function of every pending
 *  hover's pointer follower (dwelling or waiting for a landing). */
const reorderFlights = new Map<string, number | null>();
const waitingForRest = new Set<() => void>();
const pendingHovers = new Set<() => void>();

/** A reordered card flies past under a still pointer, and so do the cards that make way for it: none of
 *  them is what the pointer rests on. Hover waits until `landReorder` with the same owner. */
export function startReorderFlight(owner: string): void {
  window.clearTimeout(reorderFlights.get(owner) ?? undefined);
  reorderFlights.set(owner, null);
}

export function landReorder(owner: string): void {
  if (reorderFlights.get(owner) !== null) return;
  // One frame on, when the card that landed is drawn in its place between the others.
  reorderFlights.set(owner, window.setTimeout(() => {
    reorderFlights.delete(owner);
    if (reorderFlights.size > 0) return;
    const waits = Array.from(waitingForRest);
    waitingForRest.clear();
    for (const look of waits) look();
  }, STOPPED_MS));
}

/** Another game has started: no card of the old one is on its way any more, and none of its hovers waits. */
export function forgetReorderFlights(): void {
  for (const timer of reorderFlights.values()) window.clearTimeout(timer ?? undefined);
  reorderFlights.clear();
  for (const drop of Array.from(pendingHovers)) drop();
  // Waits without a follower, those of `afterReorderFlight`'s other callers.
  waitingForRest.clear();
}

/** Runs `look` once no reordered card is on its way any more, unless the returned function calls it off.
 *  Null, and nothing runs, when none is on its way now. */
export function afterReorderFlight(look: () => void): (() => void) | null {
  if (reorderFlights.size === 0) return null;
  waitingForRest.add(look);
  return () => { waitingForRest.delete(look); };
}

/**
 * States of one hover, and what each event does to it.
 *
 *   idle      no rest pending or held.
 *   dwelling  the 16 ms dwell timer is pending; it follows the pointer.
 *   waiting   for a reordered card to land, then the hit test decides; it follows the pointer.
 *   resting   onRest has run.
 *   held      resting, with the pointer in the bare foot corner beside the card.
 *
 * Event              idle      dwelling  waiting  resting   held
 * first/fast move    dwelling  dwelling  dwelling resting   resting
 * slow move          (1)       (2)       waiting  resting   resting
 * pressed move       idle      idle      idle     resting   resting
 * leave              idle      idle      idle     idle/held held
 * press              idle      idle      idle     resting   held
 * cancel, out(null)  idle      idle      idle     resting   idle
 * move off the card  -         -         -        -         idle
 * reset              idle      idle      idle     resting   held
 * unmount, cancelRest idle     idle      idle     idle      idle
 * landing, hit       idle      (3)       resting  resting   held
 * landing, miss      idle      (3)       idle     resting   held
 * dwell end          -         (2)       -        -         -
 *
 * (1) dwelling; as (2) if a sample of this pointer is kept, as after a press.
 * (2) resting, or waiting while a flight runs. At the dwell end the hit test must find the card,
 *     or it is idle; while a flight runs only the landing tests.
 * (3) dwelling stays: the dwell then decides.
 * Another pointer's events change nothing, nor does a move onto a card while another holds this
 * pointer's corner.
 */
/** Hover for elements the pointer has to cross to reach something else.
 *  `resting` turns true (and `onRest` runs) as soon as a mouse or pen slows or
 *  stops on the element, and stays true until it leaves. A pointer passing
 *  through, or dragging with a button held, never sets it. `pointing` says a
 *  mouse or pen is over the element, `visited` that one ever was; touch is left
 *  to its own gestures.
 *
 *  With `corner`, a rested element also stays `resting` while the pointer sits
 *  in the foot corner its tilt leaves bare. Nothing is drawn there, so a press
 *  reaches whatever shows; `holding` says the leave is deferred, `release` runs
 *  when the pointer goes and `back` when it returns to the element. */
export function useRestingHover(
  onRest: (element: Element, point: RestingPointer) => void,
  corner?: { readonly release: (target: EventTarget | null) => void; readonly back: () => void },
) {
  const [resting, setResting] = useState(false);
  const restingRef = useRef(false);
  // A touch or a second pen can cross the same card while its owner stays still.
  const owner = useRef<number | null>(null);
  const touched = useRef(false);
  const lastPoint = useRef<RestingPointer>({ x: 0, y: 0 });
  const pointing = useRef(false);
  const visited = useRef(false);
  const last = useRef<Sample | null>(null);
  const element = useRef<Element | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const holding = useRef(false);
  const unhold = useRef<(() => void) | null>(null);
  const stopWaiting = useRef<(() => void) | null>(null);
  const unfollow = useRef<(() => void) | null>(null);
  // Drops the timer or the wait for a flight, and keeps following the pointer.
  const forgetWait = useCallback(() => {
    window.clearTimeout(timer.current);
    stopWaiting.current?.();
    stopWaiting.current = null;
  }, []);
  const forgetRest = useCallback(() => {
    forgetWait();
    unfollow.current?.();
  }, [forgetWait]);
  useEffect(() => () => {
    forgetRest();
    unhold.current?.();
  }, [forgetRest]);

  const reset = useCallback(() => {
    owner.current = null;
    pointing.current = false;
    last.current = null;
    restingRef.current = false;
    setResting(false);
  }, []);

  const forsake = () => {
    forgetRest();
    reset();
  };

  // While a rest is pending, follow the pointer itself: an element that moves from under it may get no
  // leave, and a flying card does. A pointer that is gone leaves nothing to rest.
  const follow = () => {
    // The owner only changes after `forgetRest`, so a running follower is this pointer's.
    if (unfollow.current) return;
    const id = owner.current;
    const move = (event: PointerEvent) => {
      if (event.pointerId === id) lastPoint.current = { x: event.clientX, y: event.clientY };
    };
    const gone = (event: PointerEvent) => { if (event.pointerId === id) forsake(); };
    const out = (event: PointerEvent) => { if (event.relatedTarget === null) gone(event); };
    window.addEventListener("pointermove", move, true);
    window.addEventListener("pointerout", out, true);
    window.addEventListener("pointercancel", gone, true);
    pendingHovers.add(forsake);
    unfollow.current = () => {
      window.removeEventListener("pointermove", move, true);
      window.removeEventListener("pointerout", out, true);
      window.removeEventListener("pointercancel", gone, true);
      pendingHovers.delete(forsake);
      unfollow.current = null;
    };
  };

  // For a rest that comes later than the event that asked for it: the card may have moved from under
  // the pointer, which the browser reports late or not at all.
  const look = () => {
    forgetWait();
    if (!document.elementFromPoint) return settle();
    // Nothing there means the pointer is outside the window.
    const under = document.elementFromPoint(lastPoint.current.x, lastPoint.current.y);
    if (under && element.current?.contains(under)) return settle();
    forsake();
  };

  const settle = () => {
    forgetWait();
    if (restingRef.current) return;
    const stop = afterReorderFlight(look);
    if (stop) {
      stopWaiting.current = stop;
      follow();
      return;
    }
    unfollow.current?.();
    restingRef.current = true;
    setResting(true);
    if (element.current) onRest(element.current, lastPoint.current);
  };

  const track = (event: ReactPointerEvent) => {
    touched.current = event.pointerType === "touch";
    if (touched.current || (owner.current !== null && event.pointerId !== owner.current)) return;
    pointing.current = true;
    visited.current = true;
    // The underlying card gets pointerenter before the next move. Suppress its
    // mouse preview too, but leave it free for a different pointer to rest on.
    const holder = cornerHolders.get(event.pointerId);
    if (holder && holder !== event.currentTarget) return;
    owner.current = event.pointerId;
    element.current = event.currentTarget;
    lastPoint.current = { x: event.clientX, y: event.clientY };
    const returned = unhold.current !== null;
    unhold.current?.();
    // Anything that closed while the pointer was off the face opens again. Not
    // `onRest`: it measures the element where it rests, and this one is lifted.
    if (returned) corner?.back();
    if (restingRef.current) return;
    forgetWait();
    if (event.buttons !== 0) return forgetRest();
    const sample = { x: event.clientX, y: event.clientY, time: event.timeStamp };
    const previous = last.current;
    last.current = sample;
    follow();
    const elapsed = previous ? sample.time - previous.time : 0;
    const slow = previous !== null && elapsed > 0
      && Math.hypot(sample.x - previous.x, sample.y - previous.y) / elapsed < PASSING_PX_PER_MS;
    if (slow) settle();
    // The dwell decides now, unless a flight is running: then only its landing may.
    else timer.current = window.setTimeout(() => (reorderFlights.size > 0 ? settle() : look()), STOPPED_MS);
  };

  // A press is a grab or a click, not a rest: drop the pending one.
  const press = (event: ReactPointerEvent) => {
    touched.current = event.pointerType === "touch";
    if (event.pointerId === owner.current) forgetRest();
  };

  const hold = (card: Element, pointerId: number) => {
    unhold.current?.();
    const end = () => {
      window.removeEventListener("pointermove", move, true);
      window.removeEventListener("pointerout", gone, true);
      window.removeEventListener("pointercancel", cancel, true);
      if (cornerHolders.get(pointerId) === card) cornerHolders.delete(pointerId);
      holding.current = false;
      unhold.current = null;
    };
    const drop = (target: EventTarget | null = null) => {
      end();
      reset();
      corner?.release(target);
    };
    const move = (event: PointerEvent) => {
      if (event.pointerId !== owner.current) return;
      const onCard = event.target instanceof Node && card.contains(event.target);
      if (!onCard && !inFootCorner(card, event.clientX, event.clientY)) drop(event.target);
    };
    // Out of the window, or a pen lifted out of range: no move will follow.
    const gone = (event: PointerEvent) => {
      if (event.pointerId === owner.current && event.relatedTarget === null) drop();
    };
    const cancel = (event: PointerEvent) => { if (event.pointerId === owner.current) drop(); };
    // Capture, so this card lets go before the card now under the pointer asks to rest.
    window.addEventListener("pointermove", move, true);
    window.addEventListener("pointerout", gone, true);
    window.addEventListener("pointercancel", cancel, true);
    cornerHolders.set(pointerId, card);
    holding.current = true;
    unhold.current = end;
  };

  const leave = (event: ReactPointerEvent) => {
    if (owner.current === null && event.pointerType !== "touch") pointing.current = false;
    if (event.pointerId !== owner.current) return;
    forgetRest();
    const card = element.current;
    // A pointer that goes nowhere (a pen lifted away) sends no later move: nothing to hold.
    if (event.nativeEvent.relatedTarget !== null
      && corner && restingRef.current && card
      && inFootCorner(card, event.clientX, event.clientY)) {
      hold(card, event.pointerId);
      return;
    }
    reset();
  };

  // A grabbed card moves under the pointer, so its old resting hover
  // may never get a leave until the card is already returning.
  const cancelRest = useCallback(() => {
    forgetRest();
    unhold.current?.();
    reset();
  }, [forgetRest, reset]);

  return {
    cancelRest,
    resting,
    pointing,
    visited,
    touched,
    holding,
    handlers: { onPointerEnter: track, onPointerMove: track, onPointerDown: press, onPointerLeave: leave },
  };
}
