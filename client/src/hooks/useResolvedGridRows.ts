import { useIsCompactHeight } from "./useIsCompactHeight.ts";
import {
  defaultFlexLayout,
  usePreferencesStore,
  type CappedTrack,
  type GridBands,
} from "../stores/preferencesStore.ts";

/** Stored pixel caps are reference-viewport lengths, scaled by the board.
 * Compact-height mode drops the cap and retains percentage-only bands. */
const DEFAULT_BOTTOM = defaultFlexLayout().gridBands.bottom;

/** Whether the bottom band is still the stock one: nobody has dragged its splitter. */
export function isStockBottomBand(track: CappedTrack): boolean {
  return track.pct === DEFAULT_BOTTOM.pct && track.pxCap === DEFAULT_BOTTOM.pxCap;
}

function band(track: CappedTrack, isCompactHeight: boolean, floor?: string, exactFloor = false): string {
  // With the docked bar (1024px and up) the stock bottom band is exactly what the bar and the resting hand need, with
  // no percentage minimum above it, so the field can grow past main's. A band the player has dragged keeps its say
  // above that minimum, as does every band below that width.
  if (floor && exactFloor && isStockBottomBand(track)) return `minmax(0,${floor})`;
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
export function resolveGridRows(bands: GridBands, isCompactHeight: boolean, floor?: string, exactFloor = false): string {
  return `${band(bands.top, isCompactHeight)} 1fr ${band(bands.bottom, isCompactHeight, floor, exactFloor)}`;
}

export function resolveSplitGridRows(bands: GridBands, isCompactHeight: boolean, floor?: string, exactFloor = false): string {
  return `0px 1fr ${band(bands.bottom, isCompactHeight, floor, exactFloor)}`;
}

/** Read the normalized persisted bands and the live compact-height query. */
export function useResolvedGridRows(floor?: string, exactFloor = false): string {
  const bands = usePreferencesStore((s) => s.flexLayout.gridBands);
  const isCompactHeight = useIsCompactHeight();
  return resolveGridRows(bands, isCompactHeight, floor, exactFloor);
}

export function useResolvedSplitGridRows(floor?: string, exactFloor = false): string {
  const bands = usePreferencesStore((s) => s.flexLayout.gridBands);
  const isCompactHeight = useIsCompactHeight();
  return resolveSplitGridRows(bands, isCompactHeight, floor, exactFloor);
}
