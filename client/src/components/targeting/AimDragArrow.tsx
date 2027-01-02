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

/** The block drag's arrow: thicker than the hand's line, with a dark edge that reads on light and dark boards. */
export function BlockAimArrow({ line }: { line: AimLine | null }) {
  if (!line) return null;
  const color = line.valid ? "#38bdf8" : "#e2e8f0";
  const edge = { stroke: "#0b1220", opacity: line.valid ? 0.5 : 0.72 };
  const angle = Math.atan2(line.to.y - line.from.y, line.to.x - line.from.x);
  // The shaft stops inside the head. An arrow no longer than its head is the head alone.
  const long = Math.hypot(line.to.x - line.from.x, line.to.y - line.from.y) > 23.4;
  const shaft = {
    x1: line.from.x, y1: line.from.y,
    x2: line.to.x - Math.cos(angle) * 14.4, y2: line.to.y - Math.sin(angle) * 14.4,
  };
  const head = {
    d: "M0 0L-23.4 -13.2L-17.4 0L-23.4 13.2Z",
    transform: `translate(${line.to.x} ${line.to.y}) rotate(${(angle * 180) / Math.PI})`,
  };
  return createPortal(
    // Marked as an arrow overlay: drawing itself moves no card.
    <svg aria-hidden data-arrow-overlay="" className="pointer-events-none fixed inset-0 z-[150] h-full w-full overflow-visible">
      {long && <line {...shaft} {...edge} strokeWidth="10" strokeLinecap="round" />}
      <path {...head} {...edge} fill={edge.stroke} strokeWidth="4" strokeLinejoin="round" />
      {long && <line {...shaft} stroke={color} strokeWidth="6" strokeDasharray={line.valid ? undefined : "10 8"} />}
      <path {...head} fill={color} />
    </svg>, document.body,
  );
}
