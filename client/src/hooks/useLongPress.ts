import { useCallback, useEffect, useRef } from "react";

import { madeAt, seatReplayOf } from "../components/board/seatActivation.ts";

const MOVE_THRESHOLD = 10;

/** The default hold, in milliseconds, after which a press is a long press rather than a tap. */
export const LONG_PRESS_DELAY_MS = 500;

/**
 * Marks an element that handles its own taps, such as a tooltip trigger that
 * opens on a tap (`GameplayTooltip`'s `touch="toggle"`). An ancestor's long
 * press leaves capture alone for that tap. The value `"mouse"` limits this to
 * mouse presses; an empty value applies to all pointer types.
 */
export const OWNS_TAP_ATTRIBUTE = "data-owns-tap";

/** A press that may turn into a drag. The press's owner starts it at the threshold, or ends it. */
export interface DragPress {
  /** Returns whether a drag began: its lift's click is then used up, like a fired hold's. */
  start: (event: React.PointerEvent) => boolean;
  end: () => void;
}

interface UseLongPressOptions {
  delay?: number;
  /** Called on lift/cancel of a press that already fired, with the pointer
   *  type that started it. Lets a touch-only surface close what the long press
   *  opened without touching mouse behaviour. */
  onRelease?: (pointerType: string) => void;
  /** Judges a press as it goes down; a drag can begin only from what it returns. */
  drag?: (event: React.PointerEvent) => DragPress | null;
}

/** A drag's lift: its point and the mouse that made it. */
interface DragLift { x: number; y: number; pointerId: number }

/** Whether `click` can be the one the drag's lift `at` made, by what it says: a `detail` above 0 (a keyboard's click has
 *  none), no pointer type but mouse and no pointer id but the lift's where it names them, and the lift's point. Less than
 *  1 px: a lift's point can be fractional where its click's is whole. */
function isDragClick(click: MouseEvent, at: DragLift): boolean {
  const { pointerType: type, pointerId: id } = click as Partial<PointerEvent>;
  return (!type || type === "mouse") && (id === undefined || id === -1 || id === at.pointerId) && click.detail !== 0
    && Math.abs(click.clientX - at.x) < 1 && Math.abs(click.clientY - at.y) < 1;
}

/**
 * Long-press hook for pointer devices. Returns pointer event handlers and a
 * `firedRef` so callers can suppress click events that follow a long press.
 *
 * Usage:
 *   const { handlers, firedRef } = useLongPress(() => inspect(id));
 *   <div {...handlers} onClick={() => { if (!firedRef.current) handleClick(); }} />
 */
export function useLongPress(
  callback: (pointerType: string) => void,
  options?: UseLongPressOptions,
) {
  const { delay = LONG_PRESS_DELAY_MS, onRelease, drag } = options ?? {};
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const firedRef = useRef(false);
  const firedPointer = useRef<number | null>(null);
  // The live hold, for the release. `firedRef` is the caller's to consume when
  // it swallows a click, which must not cost a held finger its lift.
  const holdRef = useRef(false);
  const startPos = useRef<{ x: number; y: number } | null>(null);
  /** Completes the hold the timer waits for. */
  const fireRef = useRef<{ startedAt: number; fire: () => void } | null>(null);
  const pointerIdRef = useRef<number | null>(null);
  // Kept past `clear()` so the release knows whether a mouse or a finger
  // started the press whose timer fired.
  const pointerTypeRef = useRef("mouse");
  const dragRef = useRef<DragPress | null>(null);
  // A drag's own lift must not click its card. A mouse click needs a primary press first, so a mouse click after that
  // lift with no new press between is the drag's own. Its point only matters where a click says neither that it is a
  // finger's or a pen's nor that it is another pointer's.
  // Holds the lift while that click is still to come. Apart from the hold's own bit.
  const dragClick = useRef<DragLift | null>(null);
  const stopDragClick = useRef<(() => void) | null>(null);

  /** Follows this mouse until its primary button lifts (the last lift is a `pointerup`, one under another held button
   *  only a `pointermove`), then until a pointer or a mouse button goes down or a finger or pen lifts: the drag's
   *  click came with its lift, so a later contact is not it. A mouse press before the lift was seen means the lift was
   *  missed. */
  const watchDragLift = useCallback((pointerId: number, card: Element) => {
    const types = ["pointerdown", "pointermove", "pointerup", "mousedown", "click"] as const;
    const stop = () => {
      for (const type of types) window.removeEventListener(type, follow, true);
      dragClick.current = null;
    };
    const follow = (event: PointerEvent | MouseEvent) => {
      // A tap can send its compatibility mousedown after the lift, although its own pointer events came before it.
      if (dragClick.current && event.type === "mousedown") return stop();
      if (!(event instanceof PointerEvent) || event.type === "click") {
        // A lift off the card can send the drag's click to what holds both ends of the press: it has come then.
        if (dragClick.current && event.type === "click" && isDragClick(event, dragClick.current)
          && !card.contains(event.target as Node)) stop();
        return;
      }
      // A finger or pen down during the drag ends nothing.
      if (event.type === "pointerdown" && (dragClick.current || event.pointerType === "mouse")) return stop();
      if (dragClick.current && event.type === "pointerup" && event.pointerType !== "mouse") return stop();
      if (event.pointerType !== "mouse") return;
      // A primary press under a held button is only a move.
      if (dragClick.current && event.buttons & 1) stop();
      // A move with no button held is no lift: something hid the lift from this listener.
      else if (!dragClick.current && event.pointerId === pointerId && !(event.buttons & 1)
        && (event.type === "pointerup" || event.buttons)) {
        dragClick.current = { x: event.clientX, y: event.clientY, pointerId };
      }
    };
    for (const type of types) window.addEventListener(type, follow, true);
    stopDragClick.current = stop;
  }, []);

  useEffect(() => () => stopDragClick.current?.(), []);

  const endDrag = useCallback(() => {
    dragRef.current?.end();
    dragRef.current = null;
  }, []);

  const clear = useCallback(() => {
    endDrag();
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    pointerIdRef.current = null;
  }, [endDrag]);

  useEffect(() => clear, [clear]);

  // A move, lift, cancel or leave of the live press. While it waits to become a drag it is the mouse's: a finger or
  // pen that reports the same pointer id is another pointer.
  const isOwn = useCallback((e: React.PointerEvent) =>
    pointerIdRef.current === e.pointerId && (!dragRef.current || e.pointerType === "mouse"), []);

  const onPointerDown = useCallback(
    (e: React.PointerEvent) => {
      if (!e.isPrimary || e.button !== 0) return;
      // A fired finger or pen hold owns the element until it lifts: another press
      // taking over (a mouse beside the finger) would swallow that lift.
      const held = holdRef.current && pointerIdRef.current !== null && pointerTypeRef.current !== "mouse";
      if (held && pointerIdRef.current !== e.pointerId) return;
      firedRef.current = false;
      holdRef.current = false;
      endDrag();
      // A second contact before the first ended takes over: the first press's timer must not fire.
      if (timerRef.current) clearTimeout(timerRef.current);
      pointerIdRef.current = e.pointerId;
      pointerTypeRef.current = e.pointerType;
      startPos.current = { x: e.clientX, y: e.clientY };
      // Capture keeps the rest of the press on this element, but it also sends
      // the press's `pointerup` and `click` here rather than to the element
      // under the finger. When the press starts inside a descendant that
      // handles its own taps, leave the pointer where it is so the tap reaches
      // it. A touch pointer is captured to the element under the finger
      // anyway, and its move, up and cancel events bubble here, so the long
      // press and its cancellation work the same.
      const tapOwner = e.target instanceof Element
        ? e.target.closest(e.pointerType === "mouse"
          ? `[${OWNS_TAP_ATTRIBUTE}]`
          : `[${OWNS_TAP_ATTRIBUTE}]:not([${OWNS_TAP_ATTRIBUTE}="mouse"])`)
        : null;
      const descendantOwnsTap =
        tapOwner !== null && tapOwner !== e.currentTarget && e.currentTarget.contains(tapOwner);
      if (!descendantOwnsTap) {
        try {
          e.currentTarget.setPointerCapture?.(e.pointerId);
        } catch {
          // Pointer capture is best-effort; long-press still works without it.
        }
      }
      const fire = () => {
        firedRef.current = true;
        firedPointer.current = e.pointerId;
        holdRef.current = true;
        callback(pointerTypeRef.current);
      };
      // A seat's still picture can deliver the press late: the hold counts from when the picture handled the press.
      const startedAt = madeAt(e.nativeEvent);
      const late = seatReplayOf(e.nativeEvent) ? performance.now() - startedAt : 0;
      fireRef.current = { startedAt, fire };
      timerRef.current = setTimeout(fire, Math.max(0, delay - late));
      dragRef.current = drag?.(e) ?? null;
    },
    [callback, delay, drag, endDrag],
  );

  const onPointerMove = useCallback(
    (e: React.PointerEvent) => {
      if (!isOwn(e)) return;
      // A press that already fired keeps its pointer id until the lift: the
      // move must not clear it, or the release never reaches `onRelease` and a
      // centred touch hold stays up.
      if (holdRef.current || !startPos.current || !timerRef.current) return;
      // A lift under another held button is only a move: it still ends the press's chance to drag.
      if (!(e.buttons & 1)) endDrag();
      const dx = e.clientX - startPos.current.x;
      const dy = e.clientY - startPos.current.y;
      if (dx * dx + dy * dy > MOVE_THRESHOLD * MOVE_THRESHOLD) {
        const press = dragRef.current;
        dragRef.current = null;
        clear();
        if (press?.start(e)) watchDragLift(e.pointerId, e.currentTarget);
      }
    },
    [clear, endDrag, isOwn, watchDragLift],
  );

  const onPointerUp = useCallback((e: React.PointerEvent) => {
    if (!isOwn(e)) return;
    try {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    } catch {
      // Ignore capture-release mismatches from browsers/test harnesses.
    }
    // A seat's still picture can deliver press and lift together, after the hold was over: it still was one.
    if (timerRef.current && !holdRef.current && fireRef.current && seatReplayOf(e.nativeEvent)
      && madeAt(e.nativeEvent) - fireRef.current.startedAt >= delay) fireRef.current.fire();
    const fired = holdRef.current;
    holdRef.current = false;
    clear();
    if (fired) onRelease?.(pointerTypeRef.current);
  }, [clear, delay, isOwn, onRelease]);

  const onPointerCancel = useCallback((e: React.PointerEvent) => {
    if (!isOwn(e)) return;
    try {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    } catch {
      // Ignore capture-release mismatches from browsers/test harnesses.
    }
    const fired = holdRef.current;
    holdRef.current = false;
    clear();
    firedRef.current = false;
    if (fired) onRelease?.(pointerTypeRef.current);
  }, [clear, isOwn, onRelease]);

  const onPointerLeave = useCallback((e: React.PointerEvent) => {
    if (!isOwn(e)) return;
    clear();
  }, [clear, isOwn]);

  // Prevent the native context menu after a long press, but allow desktop right-click.
  const onContextMenu = useCallback((e: React.MouseEvent) => {
    if (timerRef.current || firedRef.current) {
      e.preventDefault();
    }
  }, []);

  return {
    handlers: {
      onPointerDown,
      onPointerMove,
      onPointerUp,
      onPointerCancel,
      onPointerLeave,
      onContextMenu,
    },
    firedRef,
    firedPointer,
    // A mouse click beside a held finger belongs to the mouse. Keep the
    // guard for the finger even after its pointer capture has ended.
    consumeClick(event: React.MouseEvent, released: number | null = null) {
      if (!firedRef.current || event.detail === 0) return false;
      const native = event.nativeEvent;
      if (!("pointerId" in native) && released != null && released !== firedPointer.current) return false;
      if (!("pointerId" in native) && holdRef.current && pointerIdRef.current !== null
        && pointerTypeRef.current !== "mouse") return false;
      if ("pointerId" in native && typeof native.pointerId === "number"
        && native.pointerId > 0 && native.pointerId !== firedPointer.current) return false;
      firedRef.current = false;
      return true;
    },
    /** Takes the click of a drag's own lift, once. */
    consumeDragClick(event: React.MouseEvent) {
      if (!dragClick.current || !isDragClick(event.nativeEvent, dragClick.current)) return false;
      stopDragClick.current?.();
      return true;
    },
    /** Drops a press still waiting on its delay, for a surface that stops
     *  delivering its events without unmounting. */
    cancel: clear,
  };
}
