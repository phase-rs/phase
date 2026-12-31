import { useGameStore } from "../stores/gameStore";
import { useUiStore } from "../stores/uiStore";

/** True from the moment the engine takes a dialog's answer until the next board
 *  lands. The prompt in the store is already answered, so Enter, Space and
 *  Escape must not act on it. */
export function isAnswerPending(): boolean {
  const answered = useUiStore.getState().answeredPrompt;
  return answered != null && answered === useGameStore.getState().waitingFor;
}
