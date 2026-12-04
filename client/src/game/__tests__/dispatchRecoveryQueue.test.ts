import { beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, GameState, SubmitResult } from "../../adapter/types";
import { AdapterError, AdapterErrorCode } from "../../adapter/types";
import { GAME_KEY_PREFIX } from "../../constants/storage";
import { useGameStore } from "../../stores/gameStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { buildGameState, buildPriorityWaitingFor } from "../../test/factories/gameStateFactory";
import { dispatchAction, isDispatchIdle } from "../dispatch";

const idb = vi.hoisted(() => ({ records: new Map<string, unknown>() }));
vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn(async (key: string) => idb.records.get(key)),
  set: vi.fn().mockResolvedValue(undefined),
}));

const pass: GameAction = { type: "PassPriority" };
const concede: GameAction = { type: "Concede", data: { player_id: 0 } };
// Valid on the restored board (Priority, player 0), so only the fence drops it.
const resolveAll: GameAction = {
  type: "BeginResolveAll",
  data: { max_resolutions: 0, scope: { type: "Own" } },
};

describe("a real recovery fences the dispatch queue", () => {
  beforeEach(() => {
    idb.records.clear();
    useGameStore.getState().reset();
  });

  it("drops the queued click behind a lost submission and never replays either action", async () => {
    const waiting = buildPriorityWaitingFor({ data: { player: 0 } });
    const onScreen = buildGameState({ waiting_for: waiting, turn_number: 5, stack: [], players: [] });
    const trusted: GameState = buildGameState({ waiting_for: waiting, turn_number: 3, stack: [], players: [] });
    idb.records.set(`${GAME_KEY_PREFIX}queue-game`, trusted);

    let failFirst!: (err: unknown) => void;
    const submitAction = vi
      .fn<EngineAdapter["submitAction"]>()
      .mockImplementationOnce(() => new Promise<SubmitResult>((_, reject) => { failFirst = reject; }));
    const adapter = buildEngineAdapterMock(trusted, { submitAction });
    useGameStore.setState({
      adapter,
      gameState: onScreen,
      waitingFor: waiting,
      gameMode: "ai",
      gameId: "queue-game",
      gameSessionGeneration: 70,
    });

    const first = dispatchAction(pass, 0);
    const queued = dispatchAction(resolveAll, 0);
    await vi.waitFor(() => expect(submitAction).toHaveBeenCalledOnce());

    failFirst(new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", true));
    await Promise.all([first, queued]);

    expect(submitAction).toHaveBeenCalledOnce();
    expect(adapter.restoreState).toHaveBeenCalledWith(trusted);
    const after = useGameStore.getState();
    expect(after.gameSessionGeneration).not.toBe(70);
    expect(after.gameState?.turn_number).toBe(3);
    expect(isDispatchIdle()).toBe(true);
  });

  it("drops a queued click that reaches the front while recovery is restoring", async () => {
    const waiting = buildPriorityWaitingFor({ data: { player: 0 } });
    const board = buildGameState({ waiting_for: waiting, turn_number: 5, stack: [], players: [] });
    let finishFirst!: (result: SubmitResult) => void;
    const submitAction = vi
      .fn<EngineAdapter["submitAction"]>()
      .mockImplementationOnce(() => new Promise<SubmitResult>((resolve) => { finishFirst = resolve; }))
      .mockResolvedValue({ events: [] });
    const adapter = buildEngineAdapterMock(board, { submitAction });
    useGameStore.setState({
      adapter,
      gameState: board,
      waitingFor: waiting,
      gameMode: "ai",
      gameId: "queue-game-2",
      gameSessionGeneration: 80,
    });

    const first = dispatchAction(pass, 0);
    const queued = dispatchAction(concede, 0);
    await vi.waitFor(() => expect(submitAction).toHaveBeenCalledOnce());

    // Recovery begins while the first click is still in the engine; the first
    // click then releases the mutex before any fence has run.
    useGameStore.setState({ engineRecoverySession: 80 });
    finishFirst({ events: [] });
    await Promise.all([first, queued]);

    expect(submitAction).toHaveBeenCalledOnce();
  });
});
