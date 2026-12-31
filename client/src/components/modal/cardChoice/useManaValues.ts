import { useGameStore } from "../../../stores/gameStore.ts";
import type { ManaValues } from "./gridSelection.ts";

// Stable empty map so a state that publishes none never busts a memo.
const NO_MANA_VALUES: ManaValues = {};

/** The engine-reported mana value per object (CR 202.3), empty when the snapshot
 *  has no map. Readers count an object with no entry as 0. */
export function useManaValues(): ManaValues {
  return useGameStore((s) => s.gameState?.derived?.mana_values) ?? NO_MANA_VALUES;
}
