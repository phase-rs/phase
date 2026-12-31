import { create } from "zustand";

import { useGameStore } from "../stores/gameStore";
import { useActiveUiStyle } from "./applyUiStyle";

/** Matches that have opened, so none opens twice: resuming or recovering one is the same match. */
const opened = new Set<string>();

/** The match whose intro is on screen. */
export const useMatchIntro = create<{ showing: string | null }>(() => ({ showing: null }));

export const endMatchIntro = () => {
  if (useMatchIntro.getState().showing !== null) useMatchIntro.setState({ showing: null });
};

/**
 * Follows the game store: a match gets its intro when its first board is
 * installed, if the style may move just then, and never later. Turning motion off
 * ends the intro for good. A match already under way when this starts (a style
 * chosen mid-match) gets none.
 */
export function trackMatchIntro(): () => void {
  const { gameId: underWay, gameState } = useGameStore.getState();
  if (underWay !== null && gameState) opened.add(underWay);
  const stopGame = useGameStore.subscribe(({ gameId, gameState }) => {
    if (gameId !== useMatchIntro.getState().showing) endMatchIntro();
    if (gameId === null || (gameState?.players.length ?? 0) < 2 || opened.has(gameId)) return;
    opened.add(gameId);
    if (useActiveUiStyle.getState().moves) useMatchIntro.setState({ showing: gameId });
  });
  const stopStyle = useActiveUiStyle.subscribe(({ moves }) => { if (!moves) endMatchIntro(); });
  return () => {
    stopGame();
    stopStyle();
    endMatchIntro();
  };
}
