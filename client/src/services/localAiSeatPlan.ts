import { AI_DECK_RANDOM, usePreferencesStore, type AiDeckSelection } from "../stores/preferencesStore";
import { effectiveAiDifficulty } from "./cedhLock";
import { loadActiveGame, type AiSeatMeta } from "./gamePersistence";

/** One AI seat's engine difficulty (already cEDH-mapped) and requested deck. */
export interface LocalAiSeatPlan {
  difficulty: string;
  deckId: AiDeckSelection;
}

/**
 * The seats chosen when this game was launched. The snapshot in
 * `ActiveGameMeta` (written by the setup page or by Host Game's all-AI start)
 * wins; `launchSeats`, the seats the launch carried in router state, stand in
 * when that snapshot was not stored or belongs to another game.
 */
export function launchedAiSeats(gameId: string, launchSeats?: AiSeatMeta[]): AiSeatMeta[] | undefined {
  const meta = loadActiveGame();
  return (meta?.id === gameId ? meta.aiSeats : undefined) ?? launchSeats;
}

/**
 * Per-seat difficulty + requested deck for a fresh local AI game. The launched
 * seats win; seats they do not cover fall back to single-player preferences.
 * Unconfigured seats default to Random — NOT to seat 0, which would clone one
 * pinned deck across every missing seat on a resume fallback.
 */
export function resolveLocalAiSeatPlan(
  gameId: string,
  playerCount: number,
  launchSeats?: AiSeatMeta[],
): LocalAiSeatPlan[] {
  const opponentCount = Math.max(1, playerCount - 1);
  const snapshot = launchedAiSeats(gameId, launchSeats);
  const { aiSeats, cedhMode } = usePreferencesStore.getState();
  return Array.from({ length: opponentCount }, (_, i) => {
    const snapshotSeat = snapshot?.[i];
    const difficulty =
      snapshotSeat?.difficulty
      ?? effectiveAiDifficulty(aiSeats[i]?.difficulty ?? "Medium", cedhMode);
    const deckId: AiDeckSelection =
      snapshotSeat && snapshotSeat.deckId !== undefined
        ? (snapshotSeat.deckId ?? AI_DECK_RANDOM)
        : (aiSeats[i]?.deckId ?? AI_DECK_RANDOM);
    return { difficulty, deckId };
  });
}
