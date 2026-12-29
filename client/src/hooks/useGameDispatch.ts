import { useCallback } from "react";

import type { GameAction } from "../adapter/types";
import { currentSnapshot, dispatchAction } from "../game/dispatch";

/** Hook delegating to the standalone dispatch. */
export function useGameDispatch(): (action: GameAction) => Promise<void> {
  return useCallback((action: GameAction) => dispatchAction(action), []);
}

export { currentSnapshot };
