import { useId } from "react";
import { createPortal } from "react-dom";
import type { AimLine } from "../../hooks/useAimDrag.ts";

/** Draw in viewport coordinates, outside the scrolling drawer. */
export function AimDragArrow({ line }: { line: AimLine | null }) {
  const id = useId().replace(/:/g, "");
  if (!line) return null;
  const color = line.valid ? "#a3e635" : "#94a3b8";
  return createPortal(
    <svg aria-hidden className="pointer-events-none fixed inset-0 z-[150] h-full w-full overflow-visible">
      <defs>
        <marker id={id} markerWidth="8" markerHeight="8" refX="7" refY="4" orient="auto">
          <path d="M0 0 L8 4 L0 8 Z" fill={color} />
        </marker>
      </defs>
      <line x1={line.from.x} y1={line.from.y} x2={line.to.x} y2={line.to.y}
        stroke={color} strokeWidth="3" strokeDasharray={line.valid ? undefined : "6 5"}
        markerEnd={`url(#${id})`} />
    </svg>, document.body,
  );
}
