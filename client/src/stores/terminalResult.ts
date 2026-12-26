import type { GameState, PlayerId } from "../adapter/types";
import { isValidFinalView } from "../services/fullTerminalResult";
import { normalizeTerminalFinalView } from "../services/terminalView";
import { useGameStore } from "./gameStore";

/** Install a terminal display, not a resumable engine snapshot. */
export function presentTerminalResult(winner: PlayerId | null, finalView?: GameState): void {
  const gameState = isValidFinalView(finalView) ? normalizeTerminalFinalView(finalView) : undefined;
  useGameStore.setState({
    waitingFor: { type: "GameOver", data: { winner } },
    ...(gameState === undefined ? {} : { gameState }),
  });
}
