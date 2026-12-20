import { useCallback, useEffect, useRef, useState } from "react";
import { useMotionValue, useMotionValueEvent, useReducedMotion } from "framer-motion";

import {
  animateUnplayableNudge,
  fadeUnplayableRose,
  UNPLAYABLE_ROSE_MS,
  UNPLAYABLE_ROSE_SHADOW,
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
  const roseShadow = useMotionValue(UNPLAYABLE_ROSE_SHADOW);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  // Motion stops a value's animation when its last listener leaves, and a stopped fade never
  // completes. The card can stop painting the edge mid-fade (the zoom or a refusal takes it),
  // so the hook listens for as long as it lives and the cue still expires.
  useMotionValueEvent(roseShadow, "change", () => {});

  useEffect(() => {
    return () => {
      clearTimeout(timerRef.current ?? undefined);
      timerRef.current = null;
      roseShadow.stop();
    };
  }, [roseShadow]);

  const nudge = useCallback(
    (element: HTMLElement | null) => {
      clearTimeout(timerRef.current ?? undefined);
      timerRef.current = null;
      setRose(true);
      if (still) {
        roseShadow.stop();
        timerRef.current = setTimeout(() => {
          timerRef.current = null;
          setRose(false);
        }, UNPLAYABLE_ROSE_MS);
      } else {
        fadeUnplayableRose(roseShadow, UNPLAYABLE_ROSE_MS, () => setRose(false));
      }
      animateUnplayableNudge(element, still);
    },
    [roseShadow, still],
  );

  // Reduced motion or speed 0 keeps the edge as it was: on for the hold, then cut.
  // "" rather than undefined: Motion keeps the last value of a style key that is merely dropped.
  return { rose, nudge, roseShadow: rose && !still ? roseShadow : ("" as const) };
}
