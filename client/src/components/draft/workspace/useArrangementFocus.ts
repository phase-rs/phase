import { useLayoutEffect, useRef, type FocusEvent } from "react";

/** Park focus on the surrounding group while a native control is disabled.
 * Restore it only if the player hasn't moved on during the request. */
export function useArrangementFocus(busy: boolean) {
  const focused = useRef<HTMLElement | null>(null);
  const parked = useRef<{ group: HTMLElement; control: HTMLElement } | null>(null);
  useLayoutEffect(() => {
    const control = focused.current;
    if (busy && control?.matches(":disabled")
      && (document.activeElement === control || document.activeElement === document.body)) {
      const group = control.closest<HTMLElement>('header, [role="dialog"], [aria-busy][tabindex="-1"]');
      if (group) {
        parked.current = { group, control };
        group.focus({ preventScroll: true });
      }
    }
    if (!busy && parked.current) {
      const previous = parked.current;
      parked.current = null;
      if (document.activeElement === previous.group) previous.control.focus({ preventScroll: true });
    }
  }, [busy]);

  return {
    onFocusCapture(event: FocusEvent<HTMLElement>) { focused.current = event.target; },
    onBlurCapture(event: FocusEvent<HTMLElement>) {
      if (!event.target.matches(":disabled")) focused.current = null;
    },
  };
}
