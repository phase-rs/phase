import { useMemo } from "react";

import { visiblePostEventSnapshot, visiblePreEventSnapshot } from "../../animation/choreography/snapshots.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { ResolvedAnimationImage, type AnimationImageSnapshot } from "./ResolvedAnimationImage.tsx";

/**
 * Loads the pictures a queued or playing meld will show, so the forge has them
 * from its first frame: each of the pair as it is on the board, and the card
 * they become once the update that brings it is offered. A face-down card is
 * never asked about.
 */
export function MeldPictureProbes() {
  const activeStep = useAnimationStore((s) => s.activeStep);
  const queue = useAnimationStore((s) => s.queue);
  const after = useAnimationStore((s) => s.animationNewState);
  const before = useGameStore((s) => s.gameState);

  const snapshots = useMemo(() => (activeStep ? [activeStep, ...queue] : queue)
    .flatMap((step) => step.effects)
    .flatMap(({ event }) => {
      if (event.type !== "Melded") return [];
      const { object_id, partner_id } = event.data;
      const pair = [object_id, partner_id]
        .map((id) => (before?.objects[id]?.face_down ? null : visiblePreEventSnapshot(id)));
      return [...pair, after?.objects[object_id]?.face_down ? null : visiblePostEventSnapshot(object_id)];
    })
    .filter((snapshot): snapshot is AnimationImageSnapshot => snapshot !== null), [activeStep, queue, after, before]);

  return snapshots.map((snapshot, index) => (
    <span
      key={`${snapshot.objectId}:${snapshot.cardName}:${index}`}
      aria-hidden
      className="pointer-events-none invisible fixed left-0 top-0 h-px w-px overflow-hidden"
    >
      <ResolvedAnimationImage snapshot={snapshot} size="normal" alt="" fallback={null} />
    </span>
  ));
}
