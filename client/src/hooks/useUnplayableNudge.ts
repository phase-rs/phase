import { useCallback, useEffect, useRef, useState } from "react";
import { useReducedMotion } from "framer-motion";

import {
  animateUnplayableNudge,
  UNPLAYABLE_ROSE_FADE_CLICK,
  UNPLAYABLE_ROSE_MS,
} from "../animation/unplayableCard.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";

function restartRoseFade(element: HTMLElement | null) {
  if (element === null || typeof element.getAnimations !== "function") return;
  for (const animation of element.getAnimations({ subtree: true })) {
    if ((animation as CSSAnimation).animationName === "rose-edge-fade-click") animation.currentTime = 0;
  }
}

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
      // A second click keeps the same class, so the fade's CSS animation would run on from the first
      // click and cut the edge while the new hold is still on: start it again.
      restartRoseFade(element);
    },
    [still],
  );

  // Reduced motion or speed 0 keeps the edge as it was: on for the hold, then cut.
  return { rose, nudge, roseFade: still ? "" : UNPLAYABLE_ROSE_FADE_CLICK };
}
