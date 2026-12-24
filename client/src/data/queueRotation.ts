import type { GameFormat } from "../adapter/types";

/** Always-available 1v1 constructed queues. */
export const STATIC_QUEUE_FORMATS: readonly GameFormat[] = ["Standard", "Pioneer", "Modern"];

/** Formats the weekly rotating slot cycles through. */
export const ROTATING_QUEUE_FORMATS: readonly GameFormat[] = [
  "Premodern",
  "Pauper",
  "Legacy",
  "Vintage",
  "Historic",
  "Timeless",
];

const WEEK_MS = 7 * 24 * 60 * 60 * 1000;

/** Deterministic weekly rotation: no votes, no server state. */
export function rotatingQueueFormat(now: Date = new Date()): GameFormat {
  const week = Math.floor(now.getTime() / WEEK_MS);
  return ROTATING_QUEUE_FORMATS[week % ROTATING_QUEUE_FORMATS.length];
}
