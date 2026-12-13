import { useCallback, useEffect, useRef, useState } from "react";
import { useReducedMotion } from "framer-motion";

import {
  animateUnplayableNudge,
  UNPLAYABLE_ROSE_MS,
} from "../animation/unplayableCard.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";

/**
 * The click/tap refusal on an unplayable card: a 9px hop with a fading side
 * shake (260ms) and the rose edge held for 900ms.
 *
 * The rose edge is React state; the hop is a one-shot Web Animation on the
 * card's inner element, so it never fights Framer's resting/transform motion.
 * Reduced motion or animation speed 0 raises the edge only.
 */
export function useUnplayableNudge() {
  const shouldReduceMotion = useReducedMotion();
  const animationSpeedMultiplier = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const still = shouldReduceMotion === true || !(animationSpeedMultiplier > 0);
  const [rose, setRose] = useState(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      clearTimeout(timerRef.current ?? undefined);
      timerRef.current = null;
    };
  }, []);

  const nudge = useCallback(
    (element: HTMLElement | null) => {
      clearTimeout(timerRef.current ?? undefined);
      setRose(true);
      timerRef.current = setTimeout(() => {
        timerRef.current = null;
        setRose(false);
      }, UNPLAYABLE_ROSE_MS);
      animateUnplayableNudge(element, still);
    },
    [still],
  );

  return { rose, nudge };
}
