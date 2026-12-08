import { useRef } from "react";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { ratioFromPointerX } from "./gridBandMath.ts";

interface FlexBase {
  width: number;
  contentWidth: number;
}

function flexBase(cell: HTMLElement): FlexBase {
  const { flexGrow, flexShrink } = cell.style;
  cell.style.flexGrow = "0";
  cell.style.flexShrink = "0";
  const width = cell.getBoundingClientRect().width;
  const style = getComputedStyle(cell);
  const padding = parseFloat(style.paddingLeft) + parseFloat(style.paddingRight);
  cell.style.flexGrow = flexGrow;
  cell.style.flexShrink = flexShrink;
  return { width, contentWidth: width - padding };
}

/**
 * A resize grip on the shared edge between the adjacent lands & support cells.
 * Unlike the old floating divider, it rides the cell (rendered inside the left
 * cell of the pair), so it travels with reordering and never inverts: it reads
 * the live `lands-col`/`support-col` flex bases on grab and maps the pointer
 * to lands' share of the remaining space, flipping when support is first.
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
  const drag = useRef<{
    grabX: number;
    pairLeft: number;
    pairWidth: number;
    leftIsLands: boolean;
    left: FlexBase;
    right: FlexBase;
  } | null>(null);

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    // Claim the press: stops the parent cell's onPointerDown → controls.start,
    // so pressing the grip resizes instead of starting a reorder.
    e.stopPropagation();
    const cell = e.currentTarget.parentElement!;
    const pair = cell.parentElement!;
    const lands = pair.querySelector<HTMLElement>('[data-flex-zone="lands-col"]');
    const support = pair.querySelector<HTMLElement>('[data-flex-zone="support-col"]');
    if (!lands || !support) return;
    const leftIsLands = lands === cell;
    const left = leftIsLands ? lands : support;
    const right = leftIsLands ? support : lands;
    const box = left.getBoundingClientRect();
    drag.current = {
      grabX: e.clientX - box.right,
      pairLeft: box.left,
      pairWidth: box.width + right.getBoundingClientRect().width,
      leftIsLands,
      left: flexBase(left),
      right: flexBase(right),
    };
    e.currentTarget.setPointerCapture(e.pointerId);
    onResizeStart();
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const sample = drag.current;
    if (!sample || e.buttons === 0) return;
    const { left, right, pairWidth, pairLeft, grabX, leftIsLands } = sample;
    const seam = e.clientX - grabX - pairLeft;
    const free = pairWidth - left.width - right.width;
    let leftShare: number;
    if (free > 0) {
      leftShare = ratioFromPointerX(seam, left.width, left.width + free);
    } else if (free < 0 && left.contentWidth > 0 && right.contentWidth > 0) {
      // In a deficit, Flexbox allocates the loss in proportion to each
      // inner basis times its shrink factor. Invert those weights.
      const lossShare = Math.min(1, Math.max(0, (seam - left.width) / free));
      const leftWeight = (1 - lossShare) * left.contentWidth;
      leftShare = leftWeight / (leftWeight + lossShare * right.contentWidth);
    } else {
      return;
    }
    // Snap when the pointer is near the *painted* default seam, not the
    // midpoint of the whole pair when their bases are unequal.
    const home = left.width + free * (free > 0 ? 0.5 : left.contentWidth / (left.contentWidth + right.contentWidth));
    if (Math.abs(seam - home) < 4) leftShare = 0.5;
    const landsShare = leftIsLands ? leftShare : 1 - leftShare;
    setFlexLandSupportRatio(landsShare);
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    drag.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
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
      // Straddles the cell's right edge so it sits on the lands↔support seam.
      className="absolute -right-2 top-0 bottom-0 z-30 flex w-4 cursor-col-resize touch-none items-center justify-center"
    >
      <span className="h-12 w-1 rounded-full bg-sky-300 shadow-[0_0_8px_2px_rgba(56,189,248,0.7)]" />
    </div>
  );
}
