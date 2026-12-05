import type { GameState } from "../adapter/types";
import { deliverDebugRestoreResult, restoreDebugGameState } from "../game/dispatch";

declare global {
  interface Window {
    __restoreGameState?: (json: string) => void;
  }
}

window.__restoreGameState = (json: string) => {
  let parsed: unknown;
  try {
    parsed = JSON.parse(json);
  } catch {
    console.error("[DevTools] Invalid JSON");
    return;
  }

  const state = (
    parsed && typeof parsed === "object" && "gameState" in parsed
      ? (parsed as { gameState: GameState }).gameState
      : parsed
  ) as GameState;

  void restoreDebugGameState(state).then((result) => deliverDebugRestoreResult(result, () => true, (current) => {
    if (current.kind === "failed") {
      console.error("[DevTools] Restore failed:", current.message);
    } else {
      console.log("[DevTools] State restored successfully");
    }
  }));
};

console.log("[DevTools] window.__restoreGameState(json) registered");
