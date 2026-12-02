import { useIsCompactHeight } from "./useIsCompactHeight.ts";
import {
  usePreferencesStore,
  type CappedTrack,
  type GridBands,
} from "../stores/preferencesStore.ts";

/** Stored pixel caps are reference-viewport lengths, scaled by the board.
 * Compact-height mode drops the cap and retains percentage-only bands. */
function band(track: CappedTrack, isCompactHeight: boolean): string {
  return isCompactHeight
    ? `minmax(0,${track.pct}%)`
    : `minmax(0,min(${track.pct}%,calc(${track.pxCap}px * var(--screen-scale, 1))))`;
}

/** Pure resolver: {@link GridBands} → CSS grid tracks. The battlefield's
 * middle `1fr` absorbs the remainder; saved percentages remain unchanged. */
export function resolveGridRows(bands: GridBands, isCompactHeight: boolean): string {
  return `${band(bands.top, isCompactHeight)} 1fr ${band(bands.bottom, isCompactHeight)}`;
}

export function resolveSplitGridRows(bands: GridBands, isCompactHeight: boolean): string {
  return `0px 1fr ${band(bands.bottom, isCompactHeight)}`;
}

/** Read the normalized persisted bands and the live compact-height query. */
export function useResolvedGridRows(): string {
  const bands = usePreferencesStore((s) => s.flexLayout.gridBands);
  const isCompactHeight = useIsCompactHeight();
  return resolveGridRows(bands, isCompactHeight);
}

export function useResolvedSplitGridRows(): string {
  const bands = usePreferencesStore((s) => s.flexLayout.gridBands);
  const isCompactHeight = useIsCompactHeight();
  return resolveSplitGridRows(bands, isCompactHeight);
}
