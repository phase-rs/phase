import { act, cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it } from "vitest";

import { nextSnapshotSeq, type GameState } from "../../adapter/types.ts";
import { MomentAnnouncer } from "../../components/hud/MomentAnnouncer.tsx";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { processRemoteUpdate } from "../dispatch.ts";

const board = gameStateFactory.withPlayers(0, 1, 2);
const snapshot = (state: GameState) => ({ state, seq: nextSnapshotSeq(), legalResult: buildLegalActionsResult() });
const commit = (state: GameState) => act(() => { useGameStore.getState().commitEngineSnapshot(snapshot(state)); });
let previousView: Pick<ReturnType<typeof useMultiplayerStore.getState>, "activePlayerId" | "isSpectator" | "playerNames">;

function renderNews() {
  render(<MomentAnnouncer />);
  return screen.getByRole("status");
}

beforeEach(() => {
  const { activePlayerId, isSpectator, playerNames } = useMultiplayerStore.getState();
  previousView = { activePlayerId, isSpectator, playerNames };
  useGameStore.getState().reset();
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, playerNames: new Map([[0, "Sam"], [1, "Ada"], [2, "Lin"]]) });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  useMultiplayerStore.setState(previousView);
});

it("announces both changed holders once, but not the same holders on a newer board", () => {
  commit(board.build());
  const status = renderNews();
  expect(status).toHaveAttribute("aria-live", "polite");

  commit(board.build({ monarch: 0, initiative: 1 }));
  const own = within(status).getByText("You are now the monarch.");
  const other = within(status).getByText("Ada has the initiative.");

  act(() => {
    useGameStore.getState().commitEngineSnapshot(snapshot(board.onTurn(2).build({ monarch: 0, initiative: 1 })), {
      events: [{ type: "InitiativeTaken", data: { player_id: 1 } }],
    });
  });
  expect(within(status).getByText("You are now the monarch.")).toBe(own);
  expect(within(status).getByText("Ada has the initiative.")).toBe(other);
});

it("is silent on the first board and on the first board of another game", () => {
  const status = renderNews();
  act(() => {
    useGameStore.getState().commitEngineSnapshot(snapshot(board.build({ monarch: 0 })), { extraState: { gameId: "first" } });
  });
  expect(status).toBeEmptyDOMElement();

  commit(board.build({ monarch: 1 }));
  expect(status).toHaveTextContent(/^Ada is now the monarch\.$/);
  act(() => {
    useGameStore.getState().commitEngineSnapshot(snapshot(board.build({ monarch: 2 })), { extraState: { gameId: "second" } });
  });
  expect(status).toBeEmptyDOMElement();
});

it("does not treat intermission as a new board, but stays silent when the next game starts", () => {
  commit(board.build({ game_number: 1, match_phase: "InGame", monarch: 0 }));
  const status = renderNews();

  commit(board.build({ game_number: 2, match_phase: "BetweenGames", monarch: 1 }));
  expect(status).toHaveTextContent(/^Ada is now the monarch\.$/);
  commit(board.build({ game_number: 2, match_phase: "InGame", monarch: 2 }));
  expect(status).toBeEmptyDOMElement();
});

it("names the current holder after an undo, including the spectator's former seat", () => {
  useMultiplayerStore.setState({ isSpectator: true });
  const earlier = board.onTurn(2).build({ monarch: 0 });
  commit(earlier);
  const status = renderNews();
  commit(board.onTurn(3).build({ monarch: 1 }));
  expect(status).toHaveTextContent(/^Ada is now the monarch\.$/);

  act(() => {
    const store = useGameStore.getState();
    store.commitEngineSnapshot(snapshot(earlier), { extraState: { rewindCount: store.rewindCount + 1 } });
  });
  expect(status).toHaveTextContent(/^Sam is now the monarch\.$/);
});

it("clears a designation that no one holds without announcing anything new", () => {
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 1, initiative: 2 }));
  const initiative = within(status).getByText("Lin has the initiative.");

  commit(board.build({ initiative: 2 }));
  expect(status).toHaveTextContent(/^Lin has the initiative\.$/);
  expect(within(status).getByText("Lin has the initiative.")).toBe(initiative);
});

it("announces an eventless board that overtakes the live designation frame", async () => {
  commit(board.build());
  const status = renderNews();
  const changed = board.onTurn(2).build({ initiative: 1 });
  const liveFrame = snapshot(changed);
  expect(status).toBeEmptyDOMElement();

  // The newer preference reply commits the holder before the event frame can publish.
  commit(changed);
  const line = within(status).getByText("Ada has the initiative.");
  await act(async () => {
    await processRemoteUpdate(liveFrame, [{ type: "InitiativeTaken", data: { player_id: 1 } }]);
  });
  expect(within(status).getByText("Ada has the initiative.")).toBe(line);
});
