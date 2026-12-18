import { useCallback, useEffect, useRef } from "react";

import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { landSupportShareFromPointerX } from "./gridBandMath.ts";

/**
 * A resize grip on the shared edge between the adjacent lands & support cells.
 * Unlike the old floating divider, it rides the cell (rendered inside the left
 * cell of the pair), so it travels with reordering and never inverts: it reads
 * the live `lands-col`/`support-col` rects at drag time and maps the pointer to
 * lands' share, flipping when support is the left cell. The store clamps.
 *
 * The seam is placed exactly under the pointer: the flex-grow room is the span
 * between the two cells less the lands cell's leading padding and the gap
 * between them. That room excludes whatever the row reserves for the action
 * rail (`useRailFootprintReserve` pads the row), so the mapping stays exact in
 * a padded row.
 *
 * The row's reserved width can change after a pointer move (a card moving out
 * from under the rail re-pads the row) and a layout projection can leave the
 * cells' rects a frame stale. While a drag is running the grip therefore
 * re-applies the latest pointer position once the cells' geometry settles.
 *
 * The parent cell starts its reorder drag from its own `onPointerDown` (Framer
 * `dragListener={false}` + `useDragControls`), so a plain synthetic
 * `stopPropagation` here is enough to claim the press for resizing — the cell's
 * drag-start never fires. `onResizeStart`/`onResizeEnd` let the parent zero the
 * Reorder.Item layout transition for the drag (it would otherwise spring-chase
 * the cell edge as `flexGrow` changes, producing a laggy "stretch").
 */
export function ColumnEdgeHandle({
  onResizeStart,
  onResizeEnd,
}: {
  onResizeStart: () => void;
  onResizeEnd: () => void;
}) {
  const setFlexLandSupportRatio = usePreferencesStore((s) => s.setFlexLandSupportRatio);
  // The pointer that owns the drag (the latest press). A second finger or pen on the grip takes over; the others'
  // moves, releases and cancels leave the drag, and the reorder suppression, alone.
  const owner = useRef<number | null>(null);
  // The latest pointer x the owner reported, re-applied when the cells settle.
  const pointerX = useRef<number | null>(null);
  const settleFrame = useRef(0);
  const observer = useRef<ResizeObserver | null>(null);
  // A grip removed mid-drag (leaving edit mode) gets no release: end the suppression it started.
  const endRef = useRef(onResizeEnd);
  useEffect(() => {
    endRef.current = onResizeEnd;
  }, [onResizeEnd]);

  const stopSettling = useCallback(() => {
    observer.current?.disconnect();
    observer.current = null;
    if (settleFrame.current && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(settleFrame.current);
      settleFrame.current = 0;
    }
  }, []);

  useEffect(
    () => () => {
      pointerX.current = null;
      stopSettling();
      if (owner.current !== null) endRef.current();
    },
    [stopSettling],
  );

  /** Put the seam under the pointer using the cells' current rects. */
  const applyPointer = useCallback((clientX: number) => {
    const lands = document.querySelector<HTMLElement>('[data-flex-zone="lands-col"]');
    const support = document.querySelector<HTMLElement>('[data-flex-zone="support-col"]');
    if (!lands || !support) return;
    const l = lands.getBoundingClientRect();
    const s = support.getBoundingClientRect();
    // The lands cell's padding-left sits between its edge and the flex-grow room.
    const pad = Number.parseFloat(getComputedStyle(lands).paddingLeft) || 0;
    let landsShare = landSupportShareFromPointerX(clientX, l, s, pad);
    // Magnetic snap to the even split (the home/default ratio).
    if (Math.abs(landsShare - 0.5) < 0.04) landsShare = 0.5;
    const current = usePreferencesStore.getState().flexLayout.landSupportRatio;
    if (current !== undefined && Math.abs(current - landsShare) < 1e-4) return;
    setFlexLandSupportRatio(landsShare);
  }, [setFlexLandSupportRatio]);

  const settle = useCallback(() => {
    if (owner.current === null || pointerX.current === null) return;
    applyPointer(pointerX.current);
  }, [applyPointer]);

  /** Apply the pointer now and again after this frame's layout (and any row re-padding) has committed. */
  const followPointer = useCallback((clientX: number) => {
    pointerX.current = clientX;
    applyPointer(clientX);
    if (typeof requestAnimationFrame === "function" && !settleFrame.current) {
      settleFrame.current = requestAnimationFrame(() => {
        settleFrame.current = 0;
        settle();
      });
    }
  }, [applyPointer, settle]);

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    // Claim the press: stops the parent cell's onPointerDown → controls.start,
    // so pressing the grip resizes instead of starting a reorder.
    e.stopPropagation();
    // Only the primary button (a finger or pen contact reports it too) starts or takes over a drag.
    if (e.button > 0) return;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
    // A takeover keeps the drag that is already running: one start, one end.
    if (owner.current === null) onResizeStart();
    owner.current = e.pointerId;
    pointerX.current = e.clientX;
    // A row that re-pads for the action rail (or resizes) under a held grip moves its cells; keep the seam on the pointer.
    if (typeof ResizeObserver !== "undefined" && observer.current === null) {
      observer.current = new ResizeObserver(settle);
      for (const zone of ["lands-col", "support-col"]) {
        const cell = document.querySelector<HTMLElement>(`[data-flex-zone="${zone}"]`);
        if (cell) observer.current.observe(cell);
      }
    }
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (owner.current !== e.pointerId || e.buttons === 0) return;
    // Releasing the primary button while another is held arrives as a move, not a release: it ends the drag too.
    if (!(e.buttons & 1)) {
      handlePointerUp(e);
      return;
    }
    followPointer(e.clientX);
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (owner.current !== e.pointerId) return;
    owner.current = null;
    pointerX.current = null;
    stopSettling();
    (e.target as HTMLElement).releasePointerCapture?.(e.pointerId);
    onResizeEnd();
  };

  return (
    <div
      role="separator"
      aria-orientation="vertical"
      data-flex-splitter="lands-support"
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      // A canceled pointer (browser interruption) must still re-enable the
      // layout animation, else reorder stays frozen after the drag.
      onPointerCancel={handlePointerUp}
      // Capture can be lost with neither of those; a no-op after them.
      onLostPointerCapture={handlePointerUp}
      // Straddles the cell's right edge so it sits on the lands↔support seam.
      className="absolute -right-2 top-0 bottom-0 z-30 flex w-4 cursor-col-resize touch-none items-center justify-center"
    >
      <span className="h-12 w-1 rounded-full bg-sky-300 shadow-[0_0_8px_2px_rgba(56,189,248,0.7)]" />
    </div>
  );
}
