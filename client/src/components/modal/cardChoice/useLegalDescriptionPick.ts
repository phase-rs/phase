import type { ObjectId } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";

/** Whether the engine lists `selected` among the selections the open choice of
 *  one card per description accepts. */
export function useLegalDescriptionPick(selected: ObjectId[]): boolean {
  const legal = useGameStore((s) => s.gameState?.derived?.legal_description_picks);
  if (!legal) return false;
  const taken = legal.groups.map(
    (group) => group.filter((id) => selected.includes(id)).length,
  );
  return (
    taken.reduce((sum, count) => sum + count, 0) === selected.length &&
    legal.picks.some((pick) => pick.every((count, group) => count === taken[group]))
  );
}
