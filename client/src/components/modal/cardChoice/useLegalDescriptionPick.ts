import type { ObjectId } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";

/** Whether the engine lists `selected` among the selections the open choice of
 *  one card per description accepts. True when it published no list: the engine
 *  checks the submission. */
export function useLegalDescriptionPick(selected: ObjectId[]): boolean {
  const picks = useGameStore((s) => s.gameState?.derived?.legal_description_picks);
  return (
    !picks ||
    picks.some(
      (pick) => pick.length === selected.length && pick.every((id) => selected.includes(id)),
    )
  );
}
