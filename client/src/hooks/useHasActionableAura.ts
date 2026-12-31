import type { ObjectId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { getWaitingForObjectChoiceIds } from "../viewmodel/gameStateView.ts";
import { useCanActForWaitingState } from "./usePlayerId.ts";

/** The Aura entry points share the viewer's authorization and engine-issued choices. */
export function useHasActionableAura(auraIds: readonly ObjectId[]): boolean {
  const canActForWaitingState = useCanActForWaitingState();
  return useGameStore((s) => {
    if (!canActForWaitingState) return false;
    const choosable = getWaitingForObjectChoiceIds(s.waitingFor);
    return auraIds.some((id) => choosable.includes(id));
  });
}
