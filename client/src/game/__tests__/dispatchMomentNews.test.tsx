import "fake-indexeddb/auto";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { nextSnapshotSeq, persistedGameStateView, type GameEvent, type GameState } from "../../adapter/types.ts";
import { noteAdapterEvent } from "../../animation/announcedEvents.ts";
import { MomentAnnouncer } from "../../components/hud/MomentAnnouncer.tsx";
import "../../i18n";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { presentTerminalResult } from "../../stores/terminalResult.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory.ts";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { deliverDebugRestoreResult, processRemoteUpdate, restoreDebugGameState, undoLastAction } from "../dispatch.ts";

const board = gameStateFactory.withPlayers(0, 1, 2).params({ match_phase: "InGame", game_number: 1 });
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

it("announces both changed holders once, using the viewer's assigned seat", () => {
  useGameStore.setState({ gameMode: "online" });
  useMultiplayerStore.setState({ activePlayerId: 1 });
  commit(board.build());
  const status = renderNews();
  expect(status).toHaveAttribute("aria-live", "polite");

  commit(board.build({ monarch: 0, initiative: 1 }));
  const monarch = spoken(status, "Sam (Seat 1) is now the monarch.");
  const initiative = spoken(status, "You have the initiative.");

  act(() => {
    useGameStore.getState().commitEngineSnapshot(snapshot(board.onTurn(2).build({ monarch: 0, initiative: 1 })), {
      events: [{ type: "InitiativeTaken", data: { player_id: 1 } }],
    });
  });
  expect(spoken(status, "Sam (Seat 1) is now the monarch.")).toBe(monarch);
  expect(spoken(status, "You have the initiative.")).toBe(initiative);

  commit(board.onTurn(3).build({ monarch: 0, initiative: 0 }));
  expect(status).toHaveAttribute("aria-atomic", "false");
  expect(spoken(status, "Sam (Seat 1) is now the monarch.")).toBe(monarch);
  expect(initiative).not.toBeInTheDocument();
  const newInitiative = spoken(status, "Sam (Seat 1) has the initiative.");
  expect(newInitiative).not.toBe(initiative);
  expect(Array.from(status.children)).toEqual([monarch, newInitiative]);
});

it("renders only the latest holder when designation changes are batched", () => {
  commit(board.build());
  const status = renderNews();
  const observer = new MutationObserver(() => {});
  observer.observe(status, { childList: true, subtree: true, characterData: true, characterDataOldValue: true });

  act(() => {
    expect(useGameStore.getState().commitEngineSnapshot(snapshot(board.build({ monarch: 1 })))).toBe(true);
    expect(useGameStore.getState().commitEngineSnapshot(snapshot(board.build({ monarch: 2 })))).toBe(true);
    expect(status).toBeEmptyDOMElement();
  });

  const mutations = observer.takeRecords();
  observer.disconnect();
  expect(status).toHaveTextContent(/^Lin \(Seat 3\) is now the monarch\.$/);
  const line = spoken(status, "Lin (Seat 3) is now the monarch.");
  expect(Array.from(status.children)).toEqual([line]);
  expect(mutations.flatMap((mutation) => Array.from(mutation.addedNodes))).toEqual([line]);
  expect(mutations.some((mutation) => mutation.type === "characterData")).toBe(false);
});

it("is silent on the first board and on the first board of another game", () => {
  const status = renderNews();
  act(() => {
    useGameStore.getState().commitEngineSnapshot(snapshot(board.build({ monarch: 0 })), { extraState: { gameId: "first" } });
  });
  expect(status).toBeEmptyDOMElement();

  commit(board.build({ monarch: 1 }));
  expect(status).toHaveTextContent(/^Ada \(Seat 2\) is now the monarch\.$/);
  act(() => {
    useGameStore.getState().commitEngineSnapshot(snapshot(board.build({ monarch: 2 })), { extraState: { gameId: "second" } });
  });
  expect(status).toBeEmptyDOMElement();
});

it("clears an old announcement when loading a save into the same game route", async () => {
  let live = board.build();
  let installation = "original";
  const position = () => mockLocalPosition(live, installation);
  const adapter = buildEngineAdapterMock(live, {
    mutateLocal: vi.fn(),
    getSnapshot: async () => ({ ...snapshot(live), localPosition: position() }),
    captureLocalCheckpoint: async () => ({ kind: "captured", context: position(), state: live }),
    restoreState: async (saved) => {
      live = persistedGameStateView(saved);
      installation = "replacement";
    },
  });
  const gameId = "saved-table";
  act(() => { useGameStore.setState({ adapter, gameId, gameMode: "local" }); });
  commit(live);
  const status = renderNews();
  live = board.build({ monarch: 1 });
  commit(live);
  spoken(status, "Ada (Seat 2) is now the monarch.");

  const generation = useGameStore.getState().gameSessionGeneration;
  const saved = board.build({ monarch: 2 });
  await act(async () => {
    const result = await restoreDebugGameState(saved, "external");
    const publish = vi.fn();
    await deliverDebugRestoreResult(result, () => true, publish);
    expect(publish).toHaveBeenCalledWith(expect.objectContaining({ kind: "applied" }));
  });

  const restored = useGameStore.getState();
  expect(restored.gameId).toBe(gameId);
  expect(restored.gameSessionGeneration).not.toBe(generation);
  expect(restored.gameState).toMatchObject({ game_number: 1, match_phase: "InGame", monarch: 2 });
  expect(status).toBeEmptyDOMElement();
});

it("clears the retained line silently when a best-of-three moves to sideboarding", () => {
  const match = gameStateFactory.withPlayers(0, 1).params({ match_config: { match_type: "Bo3" } });
  commit(match.build({ game_number: 1, match_phase: "InGame" }));
  const status = renderNews();
  commit(match.build({ game_number: 1, match_phase: "InGame", monarch: 1 }));
  expect(status).toHaveTextContent(/^Ada \(Seat 2\) is now the monarch\.$/);

  commit(match.build({ game_number: 2, match_phase: "BetweenGames", monarch: 1 }));
  expect(status).toBeEmptyDOMElement();
});

it.each([
  { game_number: 2, match_phase: "InGame" },
  { game_number: 3, match_phase: "BetweenGames" },
  { game_number: 2, match_phase: "Completed" },
] as const)("clears the old game when catch-up delivers a different $match_phase board", async (game) => {
  commit(board.build({ game_number: 1 }));
  const status = renderNews();
  commit(board.build({ game_number: 1, monarch: 1 }));
  expect(status).toHaveTextContent(/^Ada \(Seat 2\) is now the monarch\.$/);

  await act(async () => { await processRemoteUpdate(snapshot(board.build({ ...game, monarch: 2 })), []); });
  expect(status).toBeEmptyDOMElement();
});

it("isolates a player's bidirectional controls from the announcement", () => {
  useMultiplayerStore.setState({ playerNames: new Map([[1, "Ada\u202E"]]) });
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 1 }));
  expect(within(status).getByText("Ada\u202E").closest("bdi")).not.toBeNull();
});

it("distinguishes two holders whose names sound the same", () => {
  const first = "Jos\u00E9";
  const second = "Jose\u0301";
  useMultiplayerStore.setState({ playerNames: new Map([[1, first], [2, second]]) });
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 1 }));
  spoken(status, `${first} (Seat 2) is now the monarch.`);
  commit(board.build({ monarch: 2 }));
  spoken(status, `${second} (Seat 3) is now the monarch.`);
});

it("names a player without a readable name by the seat once", () => {
  useMultiplayerStore.setState({ playerNames: new Map([[1, "\u2800"]]) });
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 1, initiative: 1 }));
  spoken(status, "Seat 2 is now the monarch.");
  spoken(status, "Seat 2 has the initiative.");
});

it("distinguishes an opponent named 'you' from the viewer in Japanese", async () => {
  const { language, setLanguage } = usePreferencesStore.getState();
  try {
    await act(async () => { setLanguage("ja"); });
    useMultiplayerStore.setState({ playerNames: new Map([[1, "あなた"]]) });
    commit(board.build());
    const status = renderNews();
    commit(board.build({ monarch: 0 }));
    spoken(status, "現在の統治者はあなたです。");
    commit(board.build({ monarch: 1 }));
    spoken(status, "現在の統治者はあなた（席 2）です。");
  } finally {
    await act(async () => { setLanguage(language); });
  }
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
    expect(spoken(status, "Ada (Platz 2) ist jetzt der Monarch.")).toHaveAttribute("lang", "de");
  } finally {
    await act(async () => { setLanguage(language); });
  }
});

it("translates an eventless remote announcement in the language switched before its commit", async () => {
  const { language, setLanguage } = usePreferencesStore.getState();
  try {
    useMultiplayerStore.setState({ playerNames: new Map() });
    commit(board.build());
    const status = renderNews();
    commit(board.build({ monarch: 1 }));
    const original = spoken(status, "Seat 2 is now the monarch.");
    expect(original).toHaveAttribute("lang", "en");

    expect(usePreferencesStore.getState().language).toBe("en");
    const delivered = board.build({ monarch: 1, initiative: 1 });
    const deliveredSnapshot = snapshot(delivered);
    let remote!: Promise<void>;
    act(() => {
      setLanguage("de");
      expect(usePreferencesStore.getState().language).toBe("de");
      remote = processRemoteUpdate(deliveredSnapshot, []);
      expect(useGameStore.getState().gameState).toBe(delivered);
      expect(useGameStore.getState().lastCommittedSeq).toBe(deliveredSnapshot.seq);
    });

    expect(spoken(status, "Seat 2 is now the monarch.")).toBe(original);
    expect(original).toHaveAttribute("lang", "en");
    const line = status.lastElementChild;
    expect(line).toHaveTextContent(/^Platz 2 hat die Initiative\.$/);
    expect(line).toHaveAttribute("lang", "de");
    expect(Array.from(status.children)).toEqual([original, line]);
    await remote;
  } finally {
    await act(async () => { setLanguage(language); });
  }
});

it("keeps a background holder change in the live region on return after ten seconds", async () => {
  vi.useFakeTimers();
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  try {
    commit(board.build());
    const status = renderNews();
    await act(async () => {
      await processRemoteUpdate(snapshot(board.build({ monarch: 1 })), []);
    });
    // The remote delivery committed and announced while the tab was still hidden.
    expect(status).toHaveTextContent(/^Ada \(Seat 2\) is now the monarch\.$/);
    const line = spoken(status, "Ada (Seat 2) is now the monarch.");
    expect(Array.from(status.children)).toEqual([line]);
    act(() => {
      vi.advanceTimersByTime(10_000);
      hidden.mockReturnValue(false);
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(spoken(status, "Ada (Seat 2) is now the monarch.")).toBe(line);
    expect(Array.from(status.children)).toEqual([line]);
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
      undoCheckpoint: { state: earlier, scope: localPosition.scope!, undoWindow: localPosition.undoWindow },
    });
  });
  expect(status).toHaveTextContent(/^Ada \(Seat 2\) is now the monarch\.$/);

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
  const line = spoken(status, "Sam (Seat 1) is now the monarch.");

  await act(async () => { await processRemoteUpdate(snapshot(board.onTurn(4).build({ monarch: 0 })), []); });
  expect(spoken(status, "Sam (Seat 1) is now the monarch.")).toBe(line);
});

it.each([false, true])("clears the announcement on a terminal result (final board: %s)", (hasFinalBoard) => {
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 1 }));
  expect(status).toHaveTextContent(/^Ada \(Seat 2\) is now the monarch\.$/);

  const final = hasFinalBoard ? board.gameOver(2).build({ match_phase: "Completed", monarch: 2 }) : undefined;
  act(() => { presentTerminalResult(2, final); });
  expect(status).toBeEmptyDOMElement();
});

it("clears a designation that no one holds without announcing anything new", () => {
  commit(board.build());
  const status = renderNews();
  commit(board.build({ monarch: 1, initiative: 2 }));
  const initiative = spoken(status, "Lin (Seat 3) has the initiative.");

  commit(board.build({ initiative: 2 }));
  expect(status).toHaveTextContent(/^Lin \(Seat 3\) has the initiative\.$/);
  expect(spoken(status, "Lin (Seat 3) has the initiative.")).toBe(initiative);
});

it("announces an eventless board that overtakes the live designation frame", async () => {
  commit(board.build());
  const status = renderNews();
  const liveFrame = snapshot(board.onTurn(2).build({ initiative: 2 }));
  const newer = board.onTurn(2).build({ initiative: 1 });
  expect(status).toBeEmptyDOMElement();

  // The newer preference reply commits Ada before the older Lin frame can publish.
  commit(newer);
  expect(liveFrame.seq).toBeLessThan(useGameStore.getState().lastCommittedSeq);
  const line = spoken(status, "Ada (Seat 2) has the initiative.");

  const mutations: MutationRecord[] = [];
  const observer = new MutationObserver((records) => mutations.push(...records));
  observer.observe(status, { childList: true, subtree: true, characterData: true });
  try {
    await act(async () => {
      await processRemoteUpdate(liveFrame, [{ type: "InitiativeTaken", data: { player_id: 2 } }]);
    });
    mutations.push(...observer.takeRecords());
  } finally {
    observer.disconnect();
  }

  expect(useGameStore.getState().gameState).toBe(newer);
  expect(spoken(status, "Ada (Seat 2) has the initiative.")).toBe(line);
  expect(Array.from(status.children)).toEqual([line]);
  expect(within(status).queryByText(/Lin/)).toBeNull();
  expect(mutations).toEqual([]);
});

it("announces only the committed holder when hidden updates merge a newer board with an older initiative event", async () => {
  vi.useFakeTimers();
  let hidden = false;
  const hiddenSpy = vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
  const pending: Promise<void>[] = [];
  let unsubscribe = () => {};
  let observer: MutationObserver | undefined;
  try {
    commit(board.build());
    const status = renderNews();
    const commits: number[] = [];
    unsubscribe = useGameStore.subscribe((next, previous) => {
      if (next.gameState !== previous.gameState) commits.push(next.lastCommittedSeq);
    });
    expect(status).toBeEmptyDOMElement();

    const firstFrame = snapshot(board.onTurn(2).build());
    const linEvent: GameEvent = { type: "InitiativeTaken", data: { player_id: 2 } };
    const linFrame = snapshot(board.onTurn(2).build({ initiative: 2 }));
    const adaFrame = snapshot(board.onTurn(3).build({ initiative: 1 }));
    expect(firstFrame.seq).toBeLessThan(linFrame.seq);
    expect(linFrame.seq).toBeLessThan(adaFrame.seq);

    // The first remote update holds the dispatch mutex on an animation timer.
    const first = processRemoteUpdate(firstFrame, [{ type: "LifeChanged", data: { player_id: 1, amount: -1 } }]);
    pending.push(first);
    expect(commits).toEqual([]);

    hidden = true;
    // A newer eventless Ada board arrives before the older Lin frame, both behind the in-flight work.
    const ada = processRemoteUpdate(adaFrame, []);
    const lin = processRemoteUpdate(linFrame, [linEvent]);
    pending.push(ada, lin);
    expect(commits).toEqual([]);

    const mutations: MutationRecord[] = [];
    observer = new MutationObserver((records) => mutations.push(...records));
    observer.observe(status, { childList: true, subtree: true, characterData: true });
    await act(async () => {
      await vi.runAllTimersAsync();
      await Promise.all([first, ada, lin]);
    });
    mutations.push(...observer.takeRecords());

    expect(hidden).toBe(true);
    expect(commits).toEqual([firstFrame.seq, adaFrame.seq]);
    expect(useGameStore.getState().gameState).toBe(adaFrame.state);
    expect(useGameStore.getState().lastCommittedSeq).toBe(adaFrame.seq);
    expect(useGameStore.getState().announcedEvents).toEqual([linEvent]);
    expect(status).toHaveTextContent(/^Ada \(Seat 2\) has the initiative\.$/);

    const line = spoken(status, "Ada (Seat 2) has the initiative.");
    expect(Array.from(status.children)).toEqual([line]);
    expect(within(status).queryByText(/Lin/)).toBeNull();
    expect(mutations.flatMap((mutation) => Array.from(mutation.addedNodes))).toEqual([line]);
    expect(mutations.some((mutation) => mutation.type === "characterData")).toBe(false);

    act(() => {
      vi.advanceTimersByTime(10_000);
      hidden = false;
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(spoken(status, "Ada (Seat 2) has the initiative.")).toBe(line);
    expect(Array.from(status.children)).toEqual([line]);
  } finally {
    observer?.disconnect();
    unsubscribe();
    hidden = false;
    hiddenSpy.mockRestore();
    try {
      await vi.runAllTimersAsync();
      await Promise.allSettled(pending);
    } finally {
      vi.useRealTimers();
    }
  }
});
