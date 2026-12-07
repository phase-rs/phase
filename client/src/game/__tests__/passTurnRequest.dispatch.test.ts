import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, GameState } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import {
  buildLegalActionsResult,
  buildStackEntry,
  gameStateFactory,
} from "../../test/factories/gameStateFactory";
import { isAutomaticPassHeld } from "../automaticPassHold";
import { abandonPendingDispatches, dispatchAction } from "../dispatch";
import { dispatchPassTurn } from "../passTurnRequest";

// The deferred half of a "Fewer stops" Pass turn over the real dispatch
// pipeline: the press belongs to one game and one decision.
vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  set: vi.fn().mockResolvedValue(undefined),
}));

const clicked = gameStateFactory.withPlayers(0, 1).priority(0).onTurn(3).build();
const withSpell: GameState = { ...clicked, stack: [buildStackEntry({ id: 50 })] };
const legal = buildLegalActionsResult({ actions: [{ type: "PassPriority" }] });
const MODE: GameAction = { type: "SetPriorityPassingMode", data: { mode: "SkipLowUseWindows" } };
const REQUEST: GameAction = {
  type: "SetAutoPass",
  data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn", first_pass: "UnlessResponse" } },
};

/** An adapter that holds the mode write until released, then serves `after`. */
function seed(after: GameState = clicked, write: () => Promise<unknown> = async () => undefined) {
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  const submitted: GameAction[] = [];
  const adapter = buildEngineAdapterMock(clicked, {
    submitAction: vi.fn(async (action: GameAction) => {
      submitted.push(action);
      if (action.type === "SetPriorityPassingMode") {
        await held;
        await write();
      }
      return { events: [] };
    }) as unknown as EngineAdapter["submitAction"],
    getSnapshot: vi.fn(async () => ({ state: after, legalResult: legal, seq: nextSnapshotSeq() })),
  });
  useGameStore.setState({
    adapter, gameId: null, gameMode: "ai", gameState: clicked,
    waitingFor: clicked.waiting_for, legalActions: legal.actions,
    lastCommittedSeq: 0, pendingUndoId: null, aiSeatIds: [],
    stateHistory: [], turnCheckpoints: [], events: [], eventHistory: [], logHistory: [], nextLogSeq: 0,
  });
  return { submitted, release };
}

async function flush() {
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

const initialMode = usePreferencesStore.getState().priorityPassingMode;
const initialSpeed = usePreferencesStore.getState().animationSpeedMultiplier;

beforeEach(() => {
  abandonPendingDispatches();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows", animationSpeedMultiplier: 0 });
});

afterEach(() => {
  abandonPendingDispatches();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ priorityPassingMode: initialMode, animationSpeedMultiplier: initialSpeed });
});

describe("dispatchPassTurn on Fewer stops", () => {
  it("sends the request only after the engine has taken the mode", async () => {
    const { submitted, release } = seed();
    const sent = dispatchPassTurn();
    await flush();
    expect(submitted).toEqual([MODE]);

    release();
    await sent;
    expect(submitted).toEqual([MODE, REQUEST]);
  });

  it("holds the automatic pass from the press until the request is sent", async () => {
    const { release } = seed();
    expect(isAutomaticPassHeld()).toBe(false);
    const sent = dispatchPassTurn();
    await flush();
    expect(isAutomaticPassHeld()).toBe(true);

    release();
    await sent;
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("releases the automatic pass when the press is abandoned before it settles", async () => {
    const { submitted } = seed();
    const adapter = useGameStore.getState().adapter!;
    const submit = vi.mocked(adapter.submitAction);
    const inner = submit.getMockImplementation()!;
    // The mode write is taken; the request itself never answers.
    submit.mockImplementation(async (action, actor) => {
      if (action.type === "SetAutoPass") {
        submitted.push(action);
        return new Promise<never>(() => {});
      }
      if (action.type === "SetPriorityPassingMode") {
        submitted.push(action);
        return { events: [] };
      }
      return inner(action, actor);
    });

    void dispatchPassTurn();
    await vi.waitFor(() => expect(submitted).toEqual([MODE, REQUEST]));
    expect(isAutomaticPassHeld()).toBe(true);

    abandonPendingDispatches({ cause: "undo" });
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("drops the request when an undo, restore or new game abandons the press", async () => {
    const { submitted, release } = seed();
    const sent = dispatchPassTurn();
    await flush();

    abandonPendingDispatches({ cause: "undo" });
    release();
    await sent;
    expect(submitted).toEqual([MODE]);
  });

  it("drops the request when the game session is replaced", async () => {
    const { submitted, release } = seed();
    const sent = dispatchPassTurn();
    await flush();

    useGameStore.setState({ gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1 });
    release();
    await sent;
    expect(submitted).toEqual([MODE]);
  });

  it("drops the request when the decision on screen is no longer the one pressed on", async () => {
    const { submitted, release } = seed(withSpell);
    const sent = dispatchPassTurn();
    await flush();

    release();
    await sent;
    expect(useGameStore.getState().gameState?.stack).toHaveLength(1);
    expect(submitted).toEqual([MODE]);
  });

  // CR 117.3c: a Foretell special action, or a Two-Headed Giant teammate's pass
  // (CR 805.5b), leaves the holder, turn, phase and stack alone; only the
  // engine's window count moves.
  it("drops the request when the engine has opened a new window for the same seat", async () => {
    const { submitted, release } = seed({ ...clicked, derived: { priority_window_identity: 7 } });
    const sent = dispatchPassTurn();
    await flush();

    release();
    await sent;
    expect(useGameStore.getState().gameState?.derived?.priority_window_identity).toBe(7);
    expect(submitted).toEqual([MODE]);
  });

  it("drops the request when a new window arrives while it waits in the queue", async () => {
    // The mode write is acknowledged, but another action is ahead of the Pass
    // turn in the queue and its board is a new window.
    const { submitted, release } = seed();
    let windows = 0;
    const adapter = useGameStore.getState().adapter!;
    vi.mocked(adapter.getSnapshot).mockImplementation(async () => ({
      state: { ...clicked, derived: { priority_window_identity: windows } },
      legalResult: legal,
      seq: nextSnapshotSeq(),
    }));
    const submit = vi.mocked(adapter.submitAction);
    const held = submit.getMockImplementation()!;
    submit.mockImplementation(async (action, actor) => {
      if (action.type === "SetPhaseStops") windows = 3;
      return held(action, actor);
    });

    // The press and the board after the write carry the same window, so only a
    // check made after the queued action can see the new one.
    useGameStore.setState({ gameState: { ...clicked, derived: { priority_window_identity: 0 } } });
    const sent = dispatchPassTurn();
    await flush();
    const ahead = dispatchAction({ type: "SetPhaseStops", data: { stops: [] } });
    release();
    await Promise.all([sent, ahead]);

    expect(submitted.map((action) => action.type)).toEqual(["SetPriorityPassingMode", "SetPhaseStops"]);
  });

  it("does not send a plain request when the mode write is refused", async () => {
    const { submitted, release } = seed(clicked, async () => { throw new Error("refused"); });
    const sent = dispatchPassTurn();
    await flush();

    release();
    await sent;
    expect(submitted).toEqual([MODE]);
  });
});
