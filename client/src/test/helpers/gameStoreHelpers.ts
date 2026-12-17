import { act } from "react";
import { vi } from "vitest";

import type { GameAction, GameState, WaitingFor } from "../../adapter/types";
import { combatDecisionKey, type BlockOffer, type BlockRooms } from "../../game/choiceDraft";
import { useGameStore, type GameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import { buildGameState } from "../factories/gameStateFactory";

type GameStoreTestState = Partial<GameStore> & {
  dispatch?: GameStore["dispatch"];
  gameState?: GameState;
  legalActions?: GameAction[];
  waitingFor?: WaitingFor | null;
};

export function setGameStoreForTest({
  gameState = buildGameState(),
  waitingFor = gameState.waiting_for,
  dispatch = vi.fn().mockResolvedValue([]),
  legalActions,
  ...overrides
}: GameStoreTestState = {}) {
  act(() => {
    useGameStore.setState({
      gameState,
      waitingFor,
      dispatch,
      ...(legalActions === undefined ? {} : { legalActions }),
      ...overrides,
    });
  });

  return { dispatch, gameState, waitingFor };
}

/**
 * Bind the given block-draft rooms to the live `DeclareBlockers` prompt, as
 * `useBindBlockOffer` does with the prompt's own `block_draft_rooms`. Rooms are indexed by the
 * direct edges a blocker already holds (`block_draft_rooms` in the engine): a
 * blocker that may block two of two offered attackers is `[2, 1]`. Call it after
 * the prompt is in the store; a blocker without a row has no room.
 */
export function seedBlockRooms(rooms: BlockRooms): BlockOffer {
  const game = useGameStore.getState();
  const prompt = game.waitingFor;
  if (prompt?.type !== "DeclareBlockers") {
    throw new Error("seedBlockRooms needs the DeclareBlockers prompt in the game store");
  }
  const offer: BlockOffer = {
    key: combatDecisionKey(prompt, game.gameSessionGeneration, game.viewerInteraction, game.rewindCount),
    prompt,
    rooms,
  };
  act(() => {
    useUiStore.setState({ blockOffer: offer });
  });
  return offer;
}
