import { cubicBezier } from "framer-motion";

/** One timing for the controls that change together at a step or a pass: the corner buttons and the phase bar. */
export const CONTROL_MOTION_MS = 160;
const CURVE = [0.3, 0.7, 0.3, 1] as const;
export const CONTROL_MOTION_EASING = `cubic-bezier(${CURVE.join(",")})`;
/** The same curve as a function, for a movement drawn from computed frames. */
export const easeControlMotion = cubicBezier(...CURVE);

/** How long a control's change takes at `pace`; 0 (no motion) at speed 0, under reduced motion or in a hidden tab. */
export function controlMotionMs(pace: number): number {
  if (!(pace > 0) || document.hidden || window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return 0;
  return CONTROL_MOTION_MS * pace;
}
