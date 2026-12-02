import { useShallow } from "zustand/react/shallow";
import { objectBack } from "../services/sleeves.ts";
import { useGameStore } from "../stores/gameStore.ts";

export function useObjectBack(objectId: number | null | undefined) {
  return useGameStore(useShallow((s) => objectId == null ? undefined : objectBack(s.gameState, objectId)));
}
