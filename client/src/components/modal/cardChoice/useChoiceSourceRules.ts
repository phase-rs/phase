import { useGameStore } from "../../../stores/gameStore.ts";
import { renderDescription } from "../../../utils/description.ts";

/** The rules text the engine publishes for the ability that asks for the open
 *  choice of cards. */
export function useChoiceSourceRules(): string | undefined {
  const source = useGameStore((s) => s.gameState?.derived?.card_choice_source);
  return source && renderDescription(source.description, source.name);
}
