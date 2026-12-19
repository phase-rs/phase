import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";

/** A pointer moving faster than this (a flick, not an approach) is on its way somewhere else. */
const PASSING_PX_PER_MS = 3;
/** No movement for this long (one frame) means the pointer has stopped; a slow arrival lifts at once. */
const STOPPED_MS = 16;
/** The span a first sample's reported step is taken over. */
const FIRST_SAMPLE_MS = 8;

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
  useEffect(() => () => {
    window.clearTimeout(timer.current);
    unhold.current?.();
  }, []);

  const settle = () => {
    window.clearTimeout(timer.current);
    if (restingRef.current) return;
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
    window.clearTimeout(timer.current);
    if (event.buttons !== 0) return;
    const sample = { x: event.clientX, y: event.clientY, time: event.timeStamp };
    const previous = last.current;
    last.current = sample;
    // The first sample on the element has no history: judge it by the step the
    // browser reports for it, over one 120 Hz frame, so a slow arrival lifts at once.
    const elapsed = previous ? sample.time - previous.time : FIRST_SAMPLE_MS;
    const distance = previous
      ? Math.hypot(sample.x - previous.x, sample.y - previous.y)
      : Math.hypot(event.movementX ?? 0, event.movementY ?? 0);
    const slow = elapsed > 0 && distance / elapsed < PASSING_PX_PER_MS;
    if (slow) settle();
    else timer.current = window.setTimeout(settle, STOPPED_MS);
  };

  // A press is a grab or a click, not a rest: drop the pending one.
  const press = (event: ReactPointerEvent) => {
    touched.current = event.pointerType === "touch";
    if (event.pointerId === owner.current) window.clearTimeout(timer.current);
  };

  const reset = useCallback(() => {
    owner.current = null;
    pointing.current = false;
    last.current = null;
    restingRef.current = false;
    setResting(false);
  }, []);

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
    window.clearTimeout(timer.current);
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
    window.clearTimeout(timer.current);
    unhold.current?.();
    reset();
  }, [reset]);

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
