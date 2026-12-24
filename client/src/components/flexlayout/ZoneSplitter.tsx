import { boardGridHeightPx } from "../../utils/gridHeight.ts";
import { useRef } from "react";

import { isStockBottomBand } from "../../hooks/useResolvedGridRows.ts";
import { defaultFlexLayout, usePreferencesStore, type CappedTrack } from "../../stores/preferencesStore.ts";
import { screenScale } from "../../utils/screenScale.ts";
import { resizeBand, trackPx } from "./gridBandMath.ts";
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

/** The hand's own minimum for the bottom band, in screen pixels (0 where no hand sets one). It comes from the page's
 *  inline style while a slim hand is mounted and from the stylesheet on an upright tablet, so it is read the way the grid
 *  reads it: as a length the browser resolves. */
function handBandFloorPx(): number {
  const probe = document.createElement("div");
  probe.setAttribute("aria-hidden", "true");
  probe.style.cssText = "position:fixed;visibility:hidden;pointer-events:none;width:0;height:var(--hand-band-floor, 0px)";
  document.body.appendChild(probe);
  const px = probe.getBoundingClientRect().height;
  probe.remove();
  // A page without layout (a test DOM) draws the probe nowhere: fall back to the inline pixel value.
  const inline = Number.parseFloat(document.documentElement.style.getPropertyValue("--hand-band-floor")) || 0;
  return Math.max(Number.isFinite(px) ? px : 0, inline);
}

/** The track a bottom drag starts from: the saved one, unless the hand's minimum holds the band higher on screen, in
 *  which case the drag starts from that edge (the grip is drawn there) and the saved height would be a dead zone. */
function bottomStartTrack(saved: CappedTrack): CappedTrack {
  const scale = screenScale();
  const gridH = boardGridHeightPx();
  const savedPx = trackPx(saved, gridH, scale);
  const floor = handBandFloorPx();
  // The stock band beside the docked bar is drawn at the hand's minimum whatever the saved height says.
  if (!(floor > savedPx) && !(floor > 0 && isStockBottomBand(saved))) return saved;
  return { pct: (floor / gridH) * 100, pxCap: floor / scale };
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
    // Only the primary button (a finger or pen contact reports it too) starts or takes over a drag.
    if (e.button > 0) return;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
    const saved = usePreferencesStore.getState().flexLayout.gridBands[side];
    startRef.current = { y: e.clientY, pointerId: e.pointerId, track: side === "bottom" ? bottomStartTrack(saved) : saved };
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
    // The bottom band never goes below the hand's own minimum: the drag stops there instead of saving a height nothing shows.
    const floorPx = side === "bottom" ? handBandFloorPx() : 0;
    // The grid can change height during a drag (a reconnect banner clears), so the start height is measured in the current grid,
    // as `resizeBand` measures it.
    const gridH = boardGridHeightPx();
    const scale = screenScale();
    const deltaPx = side === "top" ? dragY : Math.max(-dragY, floorPx - trackPx(start.track, gridH, scale));
    setFlexBand(side, resizeBand(start.track, deltaPx, gridH, DEFAULT_BANDS[side], scale, floorPx));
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
      data-flex-splitter={side}
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      // A cancelled pointer ends the drag like a release; otherwise the next move over the
      // separator would resize from the stale origin with no button down.
      onPointerCancel={handlePointerUp}
      // Capture can be lost with neither of those; a no-op after them.
      onLostPointerCapture={handlePointerUp}
      className="group fixed inset-x-0 z-[71] flex h-6 -translate-y-1/2 cursor-row-resize touch-none items-center justify-center"
      style={{ top }}
    >
      <SplitterHandle orientation="horizontal" />
    </div>
  );
}
