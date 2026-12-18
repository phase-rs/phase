import { useCallback, useRef, type KeyboardEvent, type MouseEvent, type PointerEvent } from "react";

/** WebKit can label a finger's compatibility click as mouse. Keep the press on
 * this surface until its click, without carrying it into keyboard activation. */
export function useClickPointerType(onPointerDownCapture?: (event: PointerEvent<HTMLElement>) => void) {
  const press = useRef<string | undefined>(undefined);
  const clear = () => { press.current = undefined; };
  const takePointerType = useCallback((event: MouseEvent) => {
    const pointerType = press.current;
    press.current = undefined;
    if (pointerType) return pointerType;
    return "pointerType" in event.nativeEvent && typeof event.nativeEvent.pointerType === "string"
      ? event.nativeEvent.pointerType
      : undefined;
  }, []);

  return {
    handlers: {
      onPointerDownCapture: (event: PointerEvent<HTMLElement>) => {
        press.current = event.pointerType;
        onPointerDownCapture?.(event);
      },
      onPointerCancelCapture: clear,
      onKeyDownCapture: (event: KeyboardEvent) => {
        if (event.key === "Enter" || event.key === " " || event.key === "Spacebar") clear();
      },
    },
    takePointerType,
  };
}
