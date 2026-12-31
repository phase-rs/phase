import { useId } from "react";
import { createPortal } from "react-dom";
import type { AimLine } from "../../hooks/useAimDrag.ts";

export interface AimArrowEdge {
  readonly color: string;
  readonly width: number;
  readonly freeOpacity: number;
  readonly validOpacity: number;
}

export interface AimArrowPaint {
  readonly free: string;
  readonly valid: string;
  readonly width: number;
  readonly freeDash?: string;
  /** A continuous dark edge under the line (and around the arrowhead). */
  readonly edge?: AimArrowEdge;
}

/** The block drag's paint: reads on both light and dark boards. */
export const BLOCK_AIM_PAINT: AimArrowPaint = {
  free: "#e2e8f0",
  valid: "#38bdf8",
  width: 3.5,
  freeDash: "6 5",
  edge: { color: "#0b1220", width: 7, freeOpacity: 0.72, validOpacity: 0.5 },
};

const DEFAULT_PAINT: AimArrowPaint = {
  free: "#94a3b8",
  valid: "#a3e635",
  width: 3,
  freeDash: "6 5",
};

/** Draw in viewport coordinates, outside the scrolling drawer. */
export function AimDragArrow({ line, paint }: { line: AimLine | null; paint?: AimArrowPaint }) {
  const id = useId().replace(/:/g, "");
  if (!line) return null;
  const style = paint ?? DEFAULT_PAINT;
  const color = line.valid ? style.valid : style.free;
  const dash = line.valid ? undefined : style.freeDash;
  const edge = style.edge;
  const edgeOpacity = edge ? (line.valid ? edge.validOpacity : edge.freeOpacity) : 0;
  return createPortal(
    <svg aria-hidden className="pointer-events-none fixed inset-0 z-[150] h-full w-full overflow-visible">
      <defs>
        <marker
          id={id}
          markerWidth={edge ? 10 : 8}
          markerHeight={edge ? 10 : 8}
          refX={edge ? 8 : 7}
          refY={edge ? 5 : 4}
          orient="auto"
        >
          {edge && <path d="M0 0 L10 5 L0 10 Z" fill={edge.color} opacity={edgeOpacity} />}
          <path d={edge ? "M1.5 1.5 L8.5 5 L1.5 8.5 Z" : "M0 0 L8 4 L0 8 Z"} fill={color} />
        </marker>
      </defs>
      {edge && (
        <line x1={line.from.x} y1={line.from.y} x2={line.to.x} y2={line.to.y}
          stroke={edge.color} strokeWidth={edge.width} opacity={edgeOpacity} />
      )}
      <line x1={line.from.x} y1={line.from.y} x2={line.to.x} y2={line.to.y}
        stroke={color} strokeWidth={style.width} strokeDasharray={dash}
        markerEnd={`url(#${id})`} />
    </svg>, document.body,
  );
}
