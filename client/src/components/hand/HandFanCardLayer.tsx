import type { HTMLAttributes, ReactNode } from "react";

import { GAME_Z } from "../../constants/ui.ts";

type SurfaceHandlers = Pick<
  HTMLAttributes<HTMLDivElement>,
  "onPointerEnter" | "onPointerMove" | "onPointerDown" | "onPointerLeave" | "onMouseEnter" | "onMouseLeave"
>;

/** Clip in row coordinates, outside the card's tilt and drag transforms.
 *  Each card owns its layer so the active ones can still rise above the bar.
 *  The slim layer is also the hover surface for the card and its hold patch:
 *  both are DOM descendants, so a pointer on either stays inside the layer
 *  without an invisible hit pad over the neighbour.
 *
 *  The wrapper is rendered in both modes: it is the node a live press is
 *  captured to, so a `slimBar` flip must reuse it. Returning the children bare
 *  in the wide layout unmounts and remounts the card subtree, stranding a drag
 *  or hold on a detached node. `contents` keeps the wrapper out of layout. */
export function HandFanCardLayer({ slimBar, active, zIndex, surfaceHandlers, children }: {
  slimBar: boolean;
  active: boolean;
  zIndex: number;
  surfaceHandlers?: SurfaceHandlers;
  children: ReactNode;
}) {
  if (!slimBar) return <div className="contents">{children}</div>;
  return (
    <div
      className="relative pointer-events-none"
      data-hand-peek={active ? "active" : "resting"}
      // A carried card: the band's clip lets go while it is up (index.css), so its layer can rise above the bar.
      data-hand-carried={zIndex >= GAME_Z.handDrag ? "" : undefined}
      style={{ zIndex }}
      {...surfaceHandlers}
    >
      {children}
    </div>
  );
}
