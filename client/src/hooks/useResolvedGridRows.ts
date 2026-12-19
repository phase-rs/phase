import { useIsCompactHeight } from "./useIsCompactHeight.ts";
import {
  usePreferencesStore,
  type CappedTrack,
  type GridBands,
} from "../stores/preferencesStore.ts";

/** Stored pixel caps are reference-viewport lengths, scaled by the board.
 * Compact-height mode drops the cap and retains percentage-only bands. */
function band(track: CappedTrack, isCompactHeight: boolean, floor?: string): string {
  // Scratch strip mock-ups: the bottom band is exactly what the strip and the resting hand
  // need, with no percentage minimum above it, so the field can grow past main's.
  if (floor && typeof document !== "undefined" && document.documentElement.dataset.strip) {
    return `minmax(0,${floor})`;
  }
  const size = isCompactHeight
    ? `${track.pct}%`
    : `min(${track.pct}%,calc(${track.pxCap}px * var(--screen-scale, 1)))`;
  return `minmax(0,${floor ? `max(${floor},${size})` : size})`;
}

/** The bottom band never takes less than the resting peeking hand needs: the hand
 *  publishes that height (`--hand-band-floor`) from its own measured peek and the
 *  plate's rise, so it depends on nothing the stack or the board does. */
export const HAND_BAND_FLOOR = "var(--hand-band-floor, 0px)";

/** Pure resolver: {@link GridBands} → CSS grid tracks. The battlefield's
 * middle `1fr` absorbs the remainder; saved percentages remain unchanged. */
export function resolveGridRows(bands: GridBands, isCompactHeight: boolean, floor?: string): string {
  return `${band(bands.top, isCompactHeight)} 1fr ${band(bands.bottom, isCompactHeight, floor)}`;
}

export function resolveSplitGridRows(bands: GridBands, isCompactHeight: boolean, floor?: string): string {
  return `0px 1fr ${band(bands.bottom, isCompactHeight, floor)}`;
}

/** Read the normalized persisted bands and the live compact-height query. */
export function useResolvedGridRows(floor?: string): string {
  const bands = usePreferencesStore((s) => s.flexLayout.gridBands);
  const isCompactHeight = useIsCompactHeight();
  return resolveGridRows(bands, isCompactHeight, floor);
}

export function useResolvedSplitGridRows(floor?: string): string {
  const bands = usePreferencesStore((s) => s.flexLayout.gridBands);
  const isCompactHeight = useIsCompactHeight();
  return resolveSplitGridRows(bands, isCompactHeight, floor);
}
