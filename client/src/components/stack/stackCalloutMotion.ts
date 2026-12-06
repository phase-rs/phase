/**
 * The ability bubble's motion: a short fade with a slight scale, growing from its tail, like
 * the board's other hover bubbles; reduced motion only fades. Shut by its card's bolt tab
 * (AnimatePresence's `custom` is true), it shrinks back into the card instead.
 */
export function stackCalloutVariants(reduceMotion: boolean) {
  return {
    hidden: { opacity: 0, scale: reduceMotion ? 1 : 0.94 },
    shown: { opacity: 1, scale: 1 },
    gone: (shrink: boolean | undefined) => ({
      opacity: 0,
      scale: reduceMotion ? 1 : shrink ? 0.2 : 0.96,
    }),
  };
}
