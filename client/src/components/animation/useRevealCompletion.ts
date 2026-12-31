import { useCallback, useEffect, useRef } from "react";

/** A reveal finishes once, without waiting for paint in a hidden document. */
export function useRevealCompletion(expectedMs: number, onComplete: () => void, instant = false) {
  const completed = useRef(false);
  const callback = useRef(onComplete);
  callback.current = onComplete;
  const finishRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const onVisibilityChange = () => {
      if (document.hidden) finish();
    };
    const finish = () => {
      if (cancelled || completed.current) return;
      completed.current = true;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      callback.current();
    };
    finishRef.current = finish;

    if (instant || document.hidden) {
      finish();
    } else if (!completed.current) {
      document.addEventListener("visibilitychange", onVisibilityChange);
      timer = setTimeout(finish, expectedMs);
    }

    return () => {
      cancelled = true;
      finishRef.current = null;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [expectedMs, instant]);

  return useCallback(() => finishRef.current?.(), []);
}
