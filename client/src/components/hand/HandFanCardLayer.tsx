import type { HTMLAttributes, ReactNode } from "react";

type SurfaceHandlers = Pick<
  HTMLAttributes<HTMLDivElement>,
  "onPointerEnter" | "onPointerMove" | "onPointerDown" | "onPointerLeave" | "onMouseEnter" | "onMouseLeave"
>;

/** Clip in row coordinates, outside the card's tilt and drag transforms.
 *  Each card owns its layer so the active ones can still rise above the bar.
 *  The slim layer is also the hover surface for the card and its hold patch:
 *  both are DOM descendants, so a pointer on either stays inside the layer
 *  without an invisible hit pad over the neighbour. */
export function HandFanCardLayer({ slimBar, active, zIndex, surfaceHandlers, children }: {
  slimBar: boolean;
  active: boolean;
  zIndex: number;
  surfaceHandlers?: SurfaceHandlers;
  children: ReactNode;
}) {
  if (!slimBar) return children;
  return (
    <div
      className="relative pointer-events-none"
      data-hand-peek={active ? "active" : "resting"}
      style={{ zIndex }}
      {...surfaceHandlers}
    >
      {children}
    </div>
  );
}
