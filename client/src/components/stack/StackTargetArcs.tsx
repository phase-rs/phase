import { useContext, useMemo } from "react";

import type { ObjectId, StackEntry, StackEntryDisplay } from "../../adapter/types.ts";
import { drawnPendingCastHold } from "../../animation/stackAnchor.ts";
import { ArrowPlane } from "../../arrows/ArrowPlane.tsx";
import { targetRelations, type ArrowRelation } from "../../arrows/arrowRelations.ts";
import { GAME_Z_LAYER } from "../../constants/ui.ts";
import { flightVeilCovers, useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { StackPanelLeavingContext } from "./stackPanelLeaving.ts";

interface StackTargetArcsProps {
  stack: StackEntry[];
  activeEntryId: ObjectId | null;
  isCollapsed: boolean;
  detailsByEntry: Record<string, StackEntryDisplay>;
  stackEntryRepresentatives: ReadonlyMap<ObjectId, ObjectId>;
}

const NONE: readonly ArrowRelation[] = [];
const NO_POST_TARGET_SLOTS: Readonly<Record<string, StackEntryDisplay>> = {};

/** The arrows from what is on the stack to its targets. They go as soon as the panel
 *  starts to leave: what they told has happened. */
export function StackTargetArcs({
  stack,
  activeEntryId,
  isCollapsed,
  detailsByEntry,
  stackEntryRepresentatives,
}: StackTargetArcsProps) {
  const objects = useGameStore((s) => s.gameState?.objects);
  const flightVeiledObjectIds = useAnimationStore((s) => s.flightVeiledObjectIds);
  const flightVeilScopes = useAnimationStore((s) => s.flightVeilScopes);
  const postTargetSlots = useAnimationStore((s) => s.animationNewState === null
    ? null
    : s.animationNewState.derived?.stack_entry_details ?? NO_POST_TARGET_SLOTS);
  // A hold reveals itself when its cast flight lands without changing the veil
  // it already holds in common with the flight, so re-read the hold on the
  // hold's own reveal tick rather than waiting for an unrelated render.
  useAnimationStore((s) => s.pendingCastHoldShownAt);
  const panelLeaving = useContext(StackPanelLeavingContext);

  // A held copy for a pending cast is the card drawn in place of its veiled
  // stack entry; the arrow starts on the copy that is shown.
  const heldIds = stack.filter(({ id }) => drawnPendingCastHold(id) !== null).map(({ id }) => id).join(" ");

  const relations = useMemo(() => {
    if (panelLeaving || isCollapsed) return NONE;
    const held = new Set(heldIds === "" ? [] : heldIds.split(" ").map(Number));
    const veil = { flightVeiledObjectIds, flightVeilScopes };
    // A card still flying to the stack has no arrow yet.
    const shown = stack.filter(({ id }) => held.has(id) || !flightVeilCovers(veil, id, "Stack"));
    return targetRelations(shown, { details: detailsByEntry, objects, activeEntryId, held, representatives: stackEntryRepresentatives })
      .filter(({ source, slot, objectIds }) => {
        // A target on its way out keeps no arrow, once the coming state says it is no longer one.
        if (postTargetSlots === null || !objectIds?.some((id) => id !== source && flightVeiledObjectIds.has(Number(id)))) return true;
        const post = postTargetSlots[String(source)]?.targets?.[slot];
        return post !== undefined && post.current !== false;
      });
  }, [
    activeEntryId, detailsByEntry, flightVeilScopes, flightVeiledObjectIds, heldIds, isCollapsed, objects, panelLeaving,
    postTargetSlots, stack, stackEntryRepresentatives,
  ]);

  return <ArrowPlane level={GAME_Z_LAYER.spellArrow} cover="[data-stack-panel]" relations={relations} focus={null} striking={false} run={null} damageDone={false} />;
}
