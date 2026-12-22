import { useEffect, useId, useLayoutEffect, useMemo, useRef } from "react";
import { createPortal } from "react-dom";

import { GAME_Z_LAYER } from "../constants/ui.ts";
import { useArrowFocusTarget } from "../hooks/useArrowFocusTarget.ts";
import { useArrowMotionScale } from "../hooks/useArrowMotionScale.ts";
import { usePerspectivePlayerId } from "../hooks/usePlayerId.ts";
import { useAnimationStore } from "../stores/animationStore.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { blockerAssignmentPairs, useUiStore } from "../stores/uiStore.ts";
import { attackRelations, blockRelations } from "./arrowRelations.ts";
import { ArrowStage } from "./ArrowStage.ts";

/** Every attack and block arrow on the board. This component only says which exist;
 *  the {@link ArrowStage} draws and moves them without rendering again. */
export function ArrowLayer() {
  const gameState = useGameStore((s) => s.gameState);
  const session = useGameStore((s) => `${s.gameSessionGeneration}:${s.rewindCount}`);
  const draft = useUiStore((s) => s.blockerAssignments);
  // Follows the seat the board is drawn for, which differs from this player's own while
  // they control another player's turn.
  const viewer = usePerspectivePlayerId();
  const minimal = usePreferencesStore((s) => s.vfxQuality) === "minimal";
  const motionScale = useArrowMotionScale();
  const striking = useAnimationStore((s) => s.activeStep?.effects.some(
    ({ event }) => event.type === "GroupedDamageFlurry" || (event.type === "DamageDealt" && event.data.is_combat),
  ) ?? false);
  // A step enqueued on its own belongs to no run.
  const run = useAnimationStore((s) => (s.activeStep ? s.activeStep.runId ?? -1 : null));
  const cancellation = useAnimationStore((s) => s.presentationCancellationGeneration);
  const damageDone = gameState?.combat?.regular_damage_done ?? false;

  const relations = useMemo(
    () => [...blockRelations(gameState, blockerAssignmentPairs(draft), viewer), ...attackRelations(gameState, viewer)],
    [gameState, draft, viewer],
  );
  const focus = useArrowFocusTarget(relations);

  const mask = useId();
  const planeRef = useRef<SVGGElement>(null);
  const edgeRef = useRef<SVGPathElement>(null);
  const labelRef = useRef<SVGPathElement>(null);
  const stageRef = useRef<ArrowStage | null>(null);

  useLayoutEffect(() => {
    stageRef.current ??= new ArrowStage(planeRef.current!, [edgeRef.current!, labelRef.current!]);
    stageRef.current.update({ relations, focus, motionScale, minimal, session, striking, run, cancellation, damageDone });
  });
  useEffect(() => () => {
    stageRef.current?.dispose();
    stageRef.current = null;
  }, []);

  return createPortal(
    <svg
      data-arrow-overlay=""
      className={`pointer-events-none fixed inset-0 ${GAME_Z_LAYER.combatArrow} h-full w-full`}
    >
      {/* Lines turn see-through over names, power boxes and pile counts, with a soft edge. */}
      <mask id={mask} maskUnits="userSpaceOnUse" x="0" y="0" width="100%" height="100%">
        <rect width="100%" height="100%" fill="#fff" />
        <path ref={edgeRef} fill="#8a8a8a" stroke="#8a8a8a" strokeWidth={5} strokeLinejoin="round" />
        <path ref={labelRef} fill="#2a2a2a" />
      </mask>
      <g ref={planeRef} mask={`url(#${mask})`} />
    </svg>,
    document.body,
  );
}
