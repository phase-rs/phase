import { useRef } from "react";

import { defaultFlexLayout, usePreferencesStore } from "../../stores/preferencesStore.ts";
import { screenScale } from "../../utils/screenScale.ts";
import { bandPixels, canResizeBand, resizeBand, type BandLimits } from "./gridBandMath.ts";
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
  left: number;
  width: number;
  size: number;
  bandHeight: number;
  limits: BandLimits;
}

/**
 * A thin horizontal grabber on a board row boundary. Dragging it resizes the
 * adjacent track via {@link resizeBand}; the `1fr` middle row
 * absorbs the change. Positioned by {@link FlexEditOverlay} at the measured
 * boundary, so it never needs to know the grid geometry itself.
 */
export function ZoneSplitter({ side, top, left, width, size, bandHeight, limits }: ZoneSplitterProps) {
  const enabled = canResizeBand(limits, bandHeight);
  const setFlexBand = usePreferencesStore((s) => s.setFlexBand);
  const startRef = useRef<{ y: number; size: number; pointerId: number } | null>(null);

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    // Only the primary button (a finger or pen contact reports it too) starts or takes over a drag.
    if (e.button > 0 || !enabled) return;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
    startRef.current = {
      y: e.clientY,
      pointerId: e.pointerId,
      // A content floor can exceed the stored intent. Start from the seam
      // under the pointer so the first movement has no dead zone.
      size,
    };
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const start = startRef.current;
    if (start?.pointerId !== e.pointerId) return;
    // Releasing the primary button while another is held arrives as a move, not a release: it ends the drag too.
    if (e.buttons !== 0 && !(e.buttons & 1)) {
      handlePointerUp(e);
      return;
    }
    const dragY = e.clientY - start.y;
    // Top boundary grows downward; bottom boundary grows upward.
    const deltaPx = side === "top" ? dragY : -dragY;
    if (!enabled) return;
    const scale = screenScale();
    // A portrait stack can give back height during this drag. Express the
    // original seam in the current grid before applying the total movement.
    const origin = { pct: start.size * 100 / bandHeight, pxCap: start.size / scale };
    const track = resizeBand(origin, deltaPx, bandHeight, DEFAULT_BANDS[side], scale, limits);
    const saved = usePreferencesStore.getState().flexLayout.gridBands[side];
    const visible = Math.max(limits.min, Math.min(limits.max, bandPixels(saved, bandHeight, scale, limits.compact)));
    // A drag into the content floor must not erase intent saved on a larger display.
    if (Math.abs(bandPixels(track, bandHeight, scale, limits.compact) - visible) > 0.01) setFlexBand(side, track);
  };

  // Only the pointer that owns the drag (the latest press) moves or ends it; another's release or cancel leaves it running.
  const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (startRef.current?.pointerId !== e.pointerId) return;
    startRef.current = null;
    (e.target as HTMLElement).releasePointerCapture?.(e.pointerId);
  };

  return (
    <div
      role="separator"
      aria-orientation="horizontal"
      aria-disabled={!enabled}
      data-flex-splitter={side}
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      // A cancelled pointer ends the drag like a release; otherwise the next move over the
      // separator would resize from the stale origin with no button down.
      onPointerCancel={handlePointerUp}
      // Capture can be lost with neither of those; a no-op after them.
      onLostPointerCapture={handlePointerUp}
      className="group fixed inset-x-0 z-[71] flex h-6 -translate-y-1/2 cursor-row-resize touch-none items-center justify-center aria-disabled:cursor-not-allowed aria-disabled:opacity-40"
      style={{ top, left, width }}
    >
      <SplitterHandle orientation="horizontal" />
    </div>
  );
}
