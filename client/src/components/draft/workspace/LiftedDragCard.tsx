import { useReducedMotion } from "framer-motion";
import type { RefCallback } from "react";
import { createPortal } from "react-dom";

import {
  LIFTED_DRAG_GAP_PX,
  liftedInstanceIds,
  type DraftWorkspaceLiftedDrag,
  type WorkspaceDragPreviewImage,
} from "./useDraftWorkspaceDrag";

function liftedImages(lifted: DraftWorkspaceLiftedDrag): readonly WorkspaceDragPreviewImage[] {
  const { source } = lifted;
  return source.kind === "workspace"
    ? [source.previewImage ?? { src: null, alt: source.cards[0].name }]
    : source.cards.map((card, index) => source.previewImages[index] ?? { src: null, alt: card.name });
}

/**
 * The lifted copy of the dragged card or cards, drawn above everything.
 *
 * React renders it once per drag phase. The drag controller writes its
 * position to `style.transform` through `registerElement`, so following the
 * pointer never re-renders anything. The inner group carries the lift: a small
 * scale-up and tilt around the grab point, dropped for reduced motion.
 */
export function LiftedDragCard({ lifted, registerElement }: {
  lifted: DraftWorkspaceLiftedDrag;
  registerElement: RefCallback<HTMLElement>;
}) {
  const reducedMotion = useReducedMotion() === true;
  const instanceIds = liftedInstanceIds(lifted.source);
  const images = liftedImages(lifted);
  const groupWidth = instanceIds.length * lifted.cardWidth
    + Math.max(0, instanceIds.length - 1) * LIFTED_DRAG_GAP_PX;
  const grabbedInstanceId = lifted.source.kind === "workspace"
    ? lifted.source.instanceIds[0]
    : lifted.source.sourceInstanceId;
  const liftClass = reducedMotion
    ? ""
    : lifted.phase === "dragging" ? "draft-lifted-card" : "draft-lifted-card-settle";

  return createPortal(
    <div
      ref={registerElement}
      aria-hidden="true"
      data-drag-projection={grabbedInstanceId}
      data-lifted-drag-phase={lifted.phase}
      data-workspace-drag-motion={reducedMotion ? "reduced" : "enabled"}
      className="pointer-events-none fixed left-0 top-0 z-[1000]"
      style={{
        width: groupWidth,
        height: lifted.cardHeight,
        transformOrigin: "0 0",
        willChange: "transform",
      }}
    >
      <div
        data-lifted-drag-group
        className={`flex h-full w-full ${liftClass}`}
        style={{ columnGap: LIFTED_DRAG_GAP_PX, transformOrigin: `${lifted.grabX}px ${lifted.grabY}px` }}
      >
        {instanceIds.map((instanceId, index) => {
          const image = images[index];
          return image === undefined || image.src === null ? (
            <span
              key={instanceId}
              data-drag-instance-id={instanceId}
              className="block h-full shrink-0 rounded-md bg-neutral-900 shadow-[0_18px_32px_rgba(0,0,0,0.55)]"
              style={{ width: lifted.cardWidth }}
            />
          ) : (
            <img
              key={instanceId}
              data-drag-instance-id={instanceId}
              src={image.src}
              alt=""
              draggable={false}
              className="block h-full shrink-0 rounded-md object-cover shadow-[0_18px_32px_rgba(0,0,0,0.55)]"
              style={{ width: lifted.cardWidth }}
            />
          );
        })}
      </div>
    </div>,
    document.body,
  );
}
