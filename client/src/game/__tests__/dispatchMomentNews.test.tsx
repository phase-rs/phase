import { act, cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { nextSnapshotSeq, persistedGameStateView, type GameState } from "../../adapter/types.ts";
import { noteAdapterEvent } from "../../animation/announcedEvents.ts";
import { MomentAnnouncer } from "../../components/hud/MomentAnnouncer.tsx";
import "../../i18n";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { presentTerminalResult } from "../../stores/terminalResult.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { processRemoteUpdate, undoLastAction } from "../dispatch.ts";

const board = gameStateFactory.withPlayers(0, 1, 2);
const snapshot = (state: GameState) => ({ state, seq: nextSnapshotSeq(), legalResult: buildLegalActionsResult() });
const commit = (state: GameState) => act(() => { useGameStore.getState().commitEngineSnapshot(snapshot(state)); });
let previousView: Pick<ReturnType<typeof useMultiplayerStore.getState>, "activePlayerId" | "isSpectator" | "playerNames">;

function renderNews() {
  render(<MomentAnnouncer />);
  return screen.getByRole("status");
}

const spoken = (status: HTMLElement, message: string) =>
  within(status).getByText((_, node) => node?.parentElement === status && node.textContent === message);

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
  const other = spoken(status, "Ada has the initiative.");

  act(() => {
    useGameStore.getState().commitEngineSnapshot(snapshot(board.onTurn(2).build({ monarch: 0, initiative: 1 })), {
      events: [{ type: "InitiativeTaken", data: { player_id: 1 } }],
    });
  });
  expect(within(status).getByText("You are now the monarch.")).toBe(own);
  expect(spoken(status, "Ada has the initiative.")).toBe(other);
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

it("in a two-seat best-of-three, keeps the old board's news during sideboarding and clears it for game two", () => {
  const match = gameStateFactory.withPlayers(0, 1).params({ match_config: { match_type: "Bo3" } });
  commit(match.build({ game_number: 1, match_phase: "InGame" }));
  const status = renderNews();
  commit(match.build({ game_number: 1, match_phase: "InGame", monarch: 1 }));
  const original = spoken(status, "Ada is now the monarch.");

  const between = match.params({ game_number: 2, match_phase: "BetweenGames" });
  commit(between.build({ monarch: 1 }));
  expect(spoken(status, "Ada is now the monarch.")).toBe(original);
  commit(between.build({ monarch: 0 }));
  const transferred = spoken(status, "You are now the monarch.");
  commit(between.build({ monarch: 0 }));
  expect(spoken(status, "You are now the monarch.")).toBe(transferred);

  commit(match.build({ game_number: 2, match_phase: "InGame", monarch: 1 }));
  expect(status).toBeEmptyDOMElement();
});

it("keeps the same announcement when a sideboarding forfeit completes the match", () => {
  const match = gameStateFactory.withPlayers(0, 1).params({ match_config: { match_type: "Bo3" } });
  commit(match.build({ game_number: 1, match_phase: "InGame" }));
  const status = renderNews();
  commit(match.build({ game_number: 1, match_phase: "InGame", monarch: 1 }));
  const line = spoken(status, "Ada is now the monarch.");

  commit(match.build({ game_number: 2, match_phase: "BetweenGames", monarch: 1 }));
  act(() => { presentTerminalResult(1, match.gameOver(1).build({ game_number: 2, match_phase: "Completed", monarch: 1 })); });
  expect(spoken(status, "Ada is now the monarch.")).toBe(line);
});

it("clears the old game on a resync that skips straight to a new holder in game two", async () => {
  const inGame = board.params({ match_phase: "InGame" });
  commit(inGame.build({ game_number: 1 }));
  const status = renderNews();
  commit(inGame.build({ game_number: 1, monarch: 1 }));
  expect(status).toHaveTextContent(/^Ada is now the monarch\.$/);

  await act(async () => { await processRemoteUpdate(snapshot(inGame.build({ game_number: 2, monarch: 2 })), []); });
  expect(status).toBeEmptyDOMElement();
  commit(inGame.build({ game_number: 2, monarch: 1 }));
  const line = spoken(status, "Ada is now the monarch.");
  commit(inGame.onTurn(2).build({ game_number: 2, monarch: 1 }));
  expect(spoken(status, "Ada is now the monarch.")).toBe(line);
});

it("isolates a player's bidirectional controls from the announcement", () => {
  useMultiplayerStore.setState({ playerNames: new Map([[1, "Ada\u202E"]]) });
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 1 }));
  expect(within(status).getByText("Ada\u202E").closest("bdi")).not.toBeNull();
});

it("distinguishes two holders with the same display name", () => {
  useMultiplayerStore.setState({ playerNames: new Map([[1, "Ada"], [2, "Ada"]]) });
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 1 }));
  expect(status).toHaveTextContent(/^Ada \(Seat 2\) is now the monarch\.$/);
  commit(board.build({ monarch: 2 }));
  expect(status).toHaveTextContent(/^Ada \(Seat 3\) is now the monarch\.$/);
});

it("keeps a spoken line in its original language when the UI language changes", async () => {
  const { language, setLanguage } = usePreferencesStore.getState();
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 0 }));
  const line = spoken(status, "You are now the monarch.");
  try {
    await act(async () => { setLanguage("de"); });
    expect(spoken(status, "You are now the monarch.")).toBe(line);
    expect(line).toHaveAttribute("lang", "en");
    commit(board.build({ monarch: 1 }));
    expect(spoken(status, "Ada ist jetzt der Monarch.")).toHaveAttribute("lang", "de");
  } finally {
    await act(async () => { setLanguage(language); });
  }
});

it("keeps a background holder change in the live region on return after ten seconds", () => {
  vi.useFakeTimers();
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  try {
    commit(board.build());
    const status = renderNews();
    commit(board.build({ monarch: 1 }));
    act(() => {
      vi.advanceTimersByTime(10_000);
      hidden.mockReturnValue(false);
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(status).toHaveTextContent(/^Ada is now the monarch\.$/);
  } finally {
    hidden.mockRestore();
    vi.useRealTimers();
  }
});

it("announces the holder restored by Undo", async () => {
  const earlier = board.onTurn(2).build({ monarch: 0 });
  const later = board.onTurn(3).build({ monarch: 1 });
  let live = later;
  const adapter = buildEngineAdapterMock(later, {
    getState: async () => live,
    restoreState: async (saved) => { live = persistedGameStateView(saved); },
  });
  commit(earlier);
  const status = renderNews();
  const localPosition = mockLocalPosition(later);
  act(() => {
    useGameStore.setState({ adapter, gameMode: "local" });
    useGameStore.getState().commitEngineSnapshot({ ...snapshot(later), localPosition }, {
      undoCheckpoint: { state: earlier, scope: localPosition.scope! },
    });
  });
  expect(status).toHaveTextContent(/^Ada is now the monarch\.$/);

  await act(async () => { await undoLastAction(); });
  expect(status).toHaveTextContent(/^You are now the monarch\.$/);
});

it("announces a changed holder by name on a spectator's eventless reconnect snapshot", async () => {
  useMultiplayerStore.setState({ isSpectator: true });
  commit(board.onTurn(2).build({ monarch: 1 }));
  const status = renderNews();

  noteAdapterEvent({ type: "reconnecting" });
  expect(status).toBeEmptyDOMElement();
  // The provider sends reconnect boards through the same remote dispatcher as live frames.
  await act(async () => { await processRemoteUpdate(snapshot(board.onTurn(3).build({ monarch: 0 })), []); });
  const line = spoken(status, "Sam is now the monarch.");

  await act(async () => { await processRemoteUpdate(snapshot(board.onTurn(4).build({ monarch: 0 })), []); });
  expect(spoken(status, "Sam is now the monarch.")).toBe(line);
});

it("announces the holder in a terminal display before the final engine snapshot commits", () => {
  commit(board.build({ monarch: 1 }));
  const status = renderNews();

  act(() => { presentTerminalResult(2, board.gameOver(2).build({ monarch: 2 })); });
  expect(status).toHaveTextContent(/^Lin is now the monarch\.$/);
});

it("clears a designation that no one holds without announcing anything new", () => {
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 1, initiative: 2 }));
  const initiative = spoken(status, "Lin has the initiative.");

  commit(board.build({ initiative: 2 }));
  expect(status).toHaveTextContent(/^Lin has the initiative\.$/);
  expect(spoken(status, "Lin has the initiative.")).toBe(initiative);
});

it("announces an eventless board that overtakes the live designation frame", async () => {
  commit(board.build());
  const status = renderNews();
  const changed = board.onTurn(2).build({ initiative: 1 });
  const liveFrame = snapshot(changed);
  expect(status).toBeEmptyDOMElement();

  // The newer preference reply commits the holder before the event frame can publish.
  commit(changed);
  const line = spoken(status, "Ada has the initiative.");
  await act(async () => {
    await processRemoteUpdate(liveFrame, [{ type: "InitiativeTaken", data: { player_id: 1 } }]);
  });
  expect(spoken(status, "Ada has the initiative.")).toBe(line);
});
