import { useEffect, useRef } from "react";

import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { ratioFromPointerX } from "./gridBandMath.ts";

/**
 * A resize grip on the shared edge between the adjacent lands & support cells.
 * Unlike the old floating divider, it rides the cell (rendered inside the left
 * cell of the pair), so it travels with reordering and never inverts: it reads
 * the live `lands-col`/`support-col` rects at drag time and maps the pointer to
 * lands' share, flipping when support is the left cell. The store clamps.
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
  // A grip removed mid-drag (leaving edit mode) gets no release: end the suppression it started.
  const endRef = useRef(onResizeEnd);
  useEffect(() => {
    endRef.current = onResizeEnd;
  }, [onResizeEnd]);
  useEffect(
    () => () => {
      if (owner.current !== null) endRef.current();
    },
    [],
  );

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
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (owner.current !== e.pointerId || e.buttons === 0) return;
    // Releasing the primary button while another is held arrives as a move, not a release: it ends the drag too.
    if (!(e.buttons & 1)) {
      handlePointerUp(e);
      return;
    }
    const lands = document.querySelector('[data-flex-zone="lands-col"]')?.getBoundingClientRect();
    const support = document.querySelector('[data-flex-zone="support-col"]')?.getBoundingClientRect();
    if (!lands || !support) return;
    const left = Math.min(lands.left, support.left);
    const right = Math.max(lands.right, support.right);
    // ratioFromPointerX is "fraction from the left edge"; that's lands' share
    // only when lands is the left cell — otherwise it's support's share.
    let landsShare = ratioFromPointerX(e.clientX, left, right);
    if (lands.left > support.left) landsShare = 1 - landsShare;
    // Magnetic snap to the even split (the home/default ratio).
    if (Math.abs(landsShare - 0.5) < 0.04) landsShare = 0.5;
    setFlexLandSupportRatio(landsShare);
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (owner.current !== e.pointerId) return;
    owner.current = null;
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
