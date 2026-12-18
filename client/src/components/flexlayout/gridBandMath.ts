import type { CappedTrack } from "../../stores/preferencesStore.ts";

/** Per-band clamps so a resize can never collapse a zone to nothing or starve
 *  the battlefield (the `1fr` middle). A band may not exceed `MAX_FRACTION` of
 *  the viewport height. */
const MIN_PCT = 6;
const MAX_PCT = 35;
const MIN_PX = 40;
const MAX_FRACTION = 0.4;
/** Within this many px of the default band height, a resize snaps back to it. */
const SNAP_BAND_PX = 12;

export interface BandLimits {
  min: number;
  max: number;
  compact: boolean;
}

export function bandPixels(track: CappedTrack, height: number, scale: number, compact: boolean): number {
  return Math.min(height * track.pct / 100, compact ? Infinity : track.pxCap * scale);
}

export function canResizeBand(limits: BandLimits, height: number): boolean {
  return Math.max(MIN_PX, limits.min, limits.compact ? height * MIN_PCT / 100 : 0)
    < Math.min(limits.max, height * MAX_PCT / 100);
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

/**
 * Pure resize math: given a band's current {@link CappedTrack}, a pixel delta
 * (positive = grow the band), and the viewport height, return the new track.
 * `scale` converts reference-pixel caps to viewport pixels, matching the row
 * resolver. Store the inverse conversion so repeated drags never scale twice.
 */
export function resizeBand(
  current: CappedTrack,
  deltaPx: number,
  viewportH: number,
  snapToDefault?: CappedTrack,
  scale = 1,
  limits?: BandLimits,
): CappedTrack {
  // Degenerate viewport (zero / negative / NaN height — window.innerHeight can be
  // 0 transiently for a collapsed/pre-layout container): no meaningful resize is
  // possible, and the pct math below would divide by it and yield a NaN (which
  // persists as null) or a negative pxCap. Return the current track unchanged,
  // mirroring ratioFromPointerX's degenerate-region guard.
  if (!(viewportH > 0)) return current;
  if (limits && !canResizeBand(limits, viewportH)) return current;
  const compact = limits?.compact ?? false;
  const currentPx = bandPixels(current, viewportH, scale, compact);
  const minPx = Math.max(MIN_PX, limits?.min ?? 0, compact ? viewportH * MIN_PCT / 100 : 0);
  const maxPx = limits ? Math.min(limits.max, viewportH * MAX_PCT / 100) : viewportH * MAX_FRACTION;
  const nextPx = clamp(currentPx + deltaPx, minPx, maxPx);
  // Magnetic snap to the default band height (its effective px at this viewport),
  // returning the default track verbatim so the home value is restored exactly.
  if (snapToDefault) {
    const defaultPx = bandPixels(snapToDefault, viewportH, scale, compact);
    if (defaultPx >= minPx && defaultPx <= maxPx && Math.abs(nextPx - defaultPx) < SNAP_BAND_PX) {
      return { ...snapToDefault };
    }
  }
  const pct = clamp((nextPx / viewportH) * 100, MIN_PCT, MAX_PCT);
  // Round upward so the percentage cannot truncate the rounded pixel cap.
  return {
    pct: compact ? pct : Math.ceil(pct * 10) / 10,
    pxCap: clamp(Math.round(nextPx), minPx, maxPx) / scale,
  };
}

/**
 * Pure lands↔support split math: given the absolute pointer X and the left/right
 * viewport bounds of the combined two-column region, return lands' share (0..1).
 * Drift-free — derived from the pointer's absolute position rather than an
 * accumulated delta. The store applies the safety clamp; a degenerate region
 * (right ≤ left) falls back to an even split.
 */
export function ratioFromPointerX(pointerX: number, left: number, right: number): number {
  if (right <= left) return 0.5;
  return (pointerX - left) / (right - left);
}

/** The lands share whose seam (the lands cell's right edge, or the support
 *  cell's when support is the left cell) stands at `pointerX`, given the two
 *  cells' live rects. The flex-grow room is the span between the cells less the
 *  lands cell's leading padding and the gap between them, so the seam sits
 *  under the pointer rather than on the lands cell's 8px padding. */
export function landSupportShareFromPointerX(
  pointerX: number,
  lands: { left: number; right: number },
  support: { left: number; right: number },
  landsPadLeft = 0,
): number {
  if (lands.left <= support.left) {
    const gap = Math.max(0, support.left - lands.right);
    const room = support.right - lands.left - landsPadLeft - gap;
    if (!(room > 0)) return 0.5;
    return (pointerX - lands.left - landsPadLeft) / room;
  }
  const gap = Math.max(0, lands.left - support.right);
  const room = lands.right - support.left - landsPadLeft - gap;
  if (!(room > 0)) return 0.5;
  return 1 - (pointerX - support.left) / room;
}
