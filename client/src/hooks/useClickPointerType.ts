import { useCallback, useRef, type KeyboardEvent, type MouseEvent, type PointerEvent } from "react";

/** WebKit can label a finger's compatibility click as mouse. Keep the press on
 * this surface until its click, without carrying it into keyboard activation.
 * `finishBeforePress` removes a presentation copy without consuming the press. */
export function useClickPointerType(
  onPointerDownCapture?: (event: PointerEvent<HTMLElement>) => void,
  finishBeforePress?: () => void,
) {
  const presses = useRef(new Map<number, string>());
  const released = useRef<string | undefined>(undefined);
  const releasedId = useRef<number | null>(null);
  /** The pointer that lifted last, for a click that carries no id of its own. */
  const releasedPointer = useCallback(() => releasedId.current, []);
  const takePointerType = useCallback((event: MouseEvent) => {
    const pointerType = released.current;
    released.current = undefined;
    if (pointerType) return pointerType;
    return "pointerType" in event.nativeEvent && typeof event.nativeEvent.pointerType === "string"
      ? event.nativeEvent.pointerType
      : undefined;
  }, []);

  return {
    handlers: {
      onPointerDownCapture: (event: PointerEvent<HTMLElement>) => {
        if (finishBeforePress && event.isPrimary && event.button === 0) finishBeforePress();
        presses.current.set(event.pointerId, event.pointerType);
        onPointerDownCapture?.(event);
      },
      onPointerUpCapture: (event: PointerEvent<HTMLElement>) => {
        released.current = presses.current.get(event.pointerId);
        releasedId.current = event.pointerId;
        presses.current.delete(event.pointerId);
      },
      // Observe surface exits without replacing consumers' long-press leave handlers.
      onPointerOutCapture: (event: PointerEvent<HTMLElement>) => {
        if (event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget)) return;
        presses.current.delete(event.pointerId);
      },
      onPointerCancelCapture: (event: PointerEvent<HTMLElement>) => {
        presses.current.delete(event.pointerId);
      },
      onKeyDownCapture: (event: KeyboardEvent) => {
        if (event.key === "Enter" || event.key === " " || event.key === "Spacebar") {
          released.current = undefined;
          if (event.target === event.currentTarget && !event.defaultPrevented) finishBeforePress?.();
        }
      },
    },
    takePointerType,
    releasedPointer,
  };
}
