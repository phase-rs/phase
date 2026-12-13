import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";

/** A pointer moving faster than this is on its way somewhere else. */
const PASSING_PX_PER_MS = 0.5;
/** No movement for this long means the pointer has stopped. */
const STOPPED_MS = 30;

interface Sample {
  x: number;
  y: number;
  time: number;
}

/** Where the pointer was at the moment the element started resting. */
export interface RestingPointer {
  x: number;
  y: number;
}

/** Hover for elements the pointer has to cross to reach something else.
 *  `resting` turns true (and `onRest` runs) as soon as a mouse or pen slows or
 *  stops on the element, and stays true until it leaves. A pointer passing
 *  through, or dragging with a button held, never sets it. `pointing` says a
 *  mouse or pen is over the element, `visited` that one ever was; touch is left
 *  to its own gestures, and `touched` says the latest pointer was a finger, whose
 *  synthesized mouse events are not a hover. `onRest` also receives the pointer position, so a hold
 *  patch can be centred on the pointer that started the rest. */
export function useRestingHover(
  onRest: (element: Element, point: RestingPointer) => void,
) {
  const [resting, setResting] = useState(false);
  const restingRef = useRef(false);
  const pointing = useRef(false);
  const visited = useRef(false);
  const touched = useRef(false);
  const last = useRef<Sample | null>(null);
  const lastPoint = useRef<RestingPointer>({ x: 0, y: 0 });
  const element = useRef<Element | null>(null);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(timer.current), []);

  const settle = () => {
    window.clearTimeout(timer.current);
    if (restingRef.current) return;
    restingRef.current = true;
    setResting(true);
    if (element.current) onRest(element.current, lastPoint.current);
  };

  const track = (event: ReactPointerEvent) => {
    touched.current = event.pointerType === "touch";
    if (touched.current) return;
    element.current = event.currentTarget;
    lastPoint.current = { x: event.clientX, y: event.clientY };
    pointing.current = true;
    visited.current = true;
    if (restingRef.current) return;
    window.clearTimeout(timer.current);
    if (event.buttons !== 0) return;
    const sample = { x: event.clientX, y: event.clientY, time: event.timeStamp };
    const previous = last.current;
    last.current = sample;
    const elapsed = previous ? sample.time - previous.time : 0;
    const slow = previous !== null && elapsed > 0
      && Math.hypot(sample.x - previous.x, sample.y - previous.y) / elapsed < PASSING_PX_PER_MS;
    if (slow) settle();
    else timer.current = window.setTimeout(settle, STOPPED_MS);
  };

  // A press is a grab or a click, not a rest: drop the pending one.
  const press = (event: ReactPointerEvent) => {
    touched.current = event.pointerType === "touch";
    window.clearTimeout(timer.current);
  };

  const leave = () => {
    window.clearTimeout(timer.current);
    pointing.current = false;
    last.current = null;
    restingRef.current = false;
    setResting(false);
  };

  return {
    resting,
    pointing,
    visited,
    touched,
    handlers: { onPointerEnter: track, onPointerMove: track, onPointerDown: press, onPointerLeave: leave },
  };
}
