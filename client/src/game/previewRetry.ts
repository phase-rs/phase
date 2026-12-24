import { useGameStore } from "../stores/gameStore.ts";

/**
 * Signal that whatever made the transport refuse or withhold an interaction preview has cleared
 * (a takeback vote ended, or a paused game resumed), so a selection whose preview was refused
 * is asked again. The selection preview hook folds this count into its request key; nothing
 * else reads it.
 */
export function retryRefusedPreviews(): void {
  useGameStore.setState((s) => ({ previewRetryCount: s.previewRetryCount + 1 }));
}
