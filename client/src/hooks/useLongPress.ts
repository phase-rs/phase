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

interface UseLongPressOptions {
  delay?: number;
  /** Called on lift/cancel of a press that already fired, with the pointer
   *  type that started it. Lets a touch-only surface close what the long press
   *  opened without touching mouse behaviour. */
  onRelease?: (pointerType: string) => void;
  /** Called instead of letting the hold keep waiting when a mouse press moves
   *  past the move threshold while its timer is still live. Returning true
   *  makes the click that ends this press swallowed, like a fired hold. */
  onDrag?: (event: React.PointerEvent) => boolean;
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
  const { delay = LONG_PRESS_DELAY_MS, onRelease, onDrag } = options ?? {};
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

  const clear = useCallback(() => {
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    pointerIdRef.current = null;
  }, []);

  useEffect(() => clear, [clear]);

  const onPointerDown = useCallback(
    (e: React.PointerEvent) => {
      if (!e.isPrimary || e.button !== 0) return;
      // A fired finger or pen hold owns the element until it lifts: another press
      // taking over (a mouse beside the finger) would swallow that lift.
      const held = holdRef.current && pointerIdRef.current !== null && pointerTypeRef.current !== "mouse";
      if (held && pointerIdRef.current !== e.pointerId) return;
      firedRef.current = false;
      holdRef.current = false;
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
    },
    [callback, delay],
  );

  const onPointerMove = useCallback(
    (e: React.PointerEvent) => {
      if (pointerIdRef.current !== e.pointerId) return;
      // A press that already fired keeps its pointer id until the lift: the
      // move must not clear it, or the release never reaches `onRelease` and a
      // centred touch hold stays up.
      if (holdRef.current || !startPos.current || !timerRef.current) return;
      const dx = e.clientX - startPos.current.x;
      const dy = e.clientY - startPos.current.y;
      if (dx * dx + dy * dy > MOVE_THRESHOLD * MOVE_THRESHOLD) {
        clear();
        if (e.pointerType === "mouse" && onDrag?.(e) === true) {
          firedRef.current = true;
        }
      }
    },
    [clear, onDrag],
  );

  const onPointerUp = useCallback((e: React.PointerEvent) => {
    if (pointerIdRef.current !== e.pointerId) return;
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
  }, [clear, delay, onRelease]);

  const onPointerCancel = useCallback((e: React.PointerEvent) => {
    if (pointerIdRef.current !== e.pointerId) return;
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
  }, [clear, onRelease]);

  const onPointerLeave = useCallback((e: React.PointerEvent) => {
    if (pointerIdRef.current !== e.pointerId) return;
    clear();
  }, [clear]);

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
    /** Drops a press still waiting on its delay, for a surface that stops
     *  delivering its events without unmounting. */
    cancel: clear,
  };
}
