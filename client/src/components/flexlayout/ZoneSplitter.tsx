import { useRef } from "react";

import { defaultFlexLayout, usePreferencesStore, type CappedTrack } from "../../stores/preferencesStore.ts";
import { screenScale } from "../../utils/screenScale.ts";
import { resizeBand } from "./gridBandMath.ts";
import { SplitterHandle } from "./SplitterHandle.tsx";

/** Default band tracks (computed once) — the snap-home target for band resizes. */
const DEFAULT_BANDS = defaultFlexLayout().gridBands;

interface ZoneSplitterProps {
  /** Which band this grabber resizes. "top" sits on the opponent/battlefield
   *  boundary (drag down to grow); "bottom" on the battlefield/player boundary
   *  (drag up to grow). */
  side: "top" | "bottom";
  /** Viewport Y (px) of the boundary this grabber straddles. */
  top: number;
}

/**
 * A thin horizontal grabber on a board row boundary. Dragging it resizes the
 * adjacent {@link CappedTrack} via {@link resizeBand}; the `1fr` middle row
 * absorbs the change. Positioned by {@link FlexEditOverlay} at the measured
 * boundary, so it never needs to know the grid geometry itself.
 */
export function ZoneSplitter({ side, top }: ZoneSplitterProps) {
  const setFlexBand = usePreferencesStore((s) => s.setFlexBand);
  const startRef = useRef<{ y: number; track: CappedTrack; pointerId: number } | null>(null);

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
    startRef.current = {
      y: e.clientY,
      pointerId: e.pointerId,
      track: usePreferencesStore.getState().flexLayout.gridBands[side],
    };
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const start = startRef.current;
    if (!start) return;
    const dragY = e.clientY - start.y;
    // Top boundary grows downward; bottom boundary grows upward.
    const deltaPx = side === "top" ? dragY : -dragY;
    setFlexBand(side, resizeBand(start.track, deltaPx, window.innerHeight, DEFAULT_BANDS[side], screenScale()));
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    startRef.current = null;
    (e.target as HTMLElement).releasePointerCapture?.(e.pointerId);
  };

  const handlePointerCancel = (e: React.PointerEvent<HTMLDivElement>) => {
    // Only the pointer that owns the drag can cancel it; another pointer's cancel leaves it running.
    if (startRef.current?.pointerId !== e.pointerId) return;
    handlePointerUp(e);
  };

  return (
    <div
      role="separator"
      aria-orientation="horizontal"
      data-flex-splitter={side}
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      // A cancelled pointer ends the drag like a release; otherwise the next move over the
      // separator would resize from the stale origin with no button down.
      onPointerCancel={handlePointerCancel}
      className="group fixed inset-x-0 z-[71] flex h-6 -translate-y-1/2 cursor-row-resize touch-none items-center justify-center"
      style={{ top }}
    >
      <SplitterHandle orientation="horizontal" />
    </div>
  );
}
