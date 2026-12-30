import { useMemo } from "react";

import { GAME_Z_LAYER } from "../constants/ui.ts";
import { useArrowFocusTarget } from "../hooks/useArrowFocusTarget.ts";
import { usePerspectivePlayerId } from "../hooks/usePlayerId.ts";
import { useAnimationStore } from "../stores/animationStore.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { blockerAssignmentPairs, useUiStore } from "../stores/uiStore.ts";
import { ArrowPlane } from "./ArrowPlane.tsx";
import { attackRelations, blockRelations } from "./arrowRelations.ts";

/** Every attack and block arrow on the board. */
export function ArrowLayer() {
  const gameState = useGameStore((s) => s.gameState);
  const draft = useUiStore((s) => s.blockerAssignments);
  // Follows the seat the board is drawn for, which differs from this player's own while
  // they control another player's turn.
  const viewer = usePerspectivePlayerId();
  const striking = useAnimationStore((s) => s.activeStep?.effects.some(
    ({ event }) => event.type === "GroupedDamageFlurry" || (event.type === "DamageDealt" && event.data.is_combat),
  ) ?? false);
  // A step enqueued on its own belongs to no run.
  const run = useAnimationStore((s) => (s.activeStep ? s.activeStep.runId ?? -1 : null));

  const relations = useMemo(
    () => [...blockRelations(gameState, blockerAssignmentPairs(draft), viewer), ...attackRelations(gameState, viewer)],
    [gameState, draft, viewer],
  );
  const focus = useArrowFocusTarget(relations);

  return (
    <ArrowPlane
      level={GAME_Z_LAYER.combatArrow}
      followsDrag
      relations={relations}
      focus={focus}
      striking={striking}
      run={run}
      damageDone={gameState?.combat?.regular_damage_done ?? false}
    />
  );
}
