/**
 * The game loop asks `isAutomaticPassInFlight` whether its own pass, not the player's, is answering a window. Through
 * the real dispatch pipeline against an adapter whose replies are held open: false before, true once the automatic
 * pass reached the engine, false again once its reply came; and false while it only waits in the queue behind another
 * action.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { buildLegalActionsResult, gameStateFactory } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction, isAutomaticPassInFlight } from "../dispatch";

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  set: vi.fn().mockResolvedValue(undefined),
}));

const PASS: GameAction = { type: "PassPriority" };
const board = gameStateFactory.withPlayers(0, 1).priority(0).onTurn(3).build();
const legal = buildLegalActionsResult({ actions: [PASS] });

/** An adapter that records every action it is sent and holds every reply until `release`. */
function seed() {
  const actions: GameAction[] = [];
  const gates: (() => void)[] = [];
  const adapter = buildEngineAdapterMock(board, {
    submitAction: vi.fn(async (action: GameAction) => {
      actions.push(action);
      await new Promise<void>((resolve) => gates.push(resolve));
      return { events: [] };
    }) as unknown as EngineAdapter["submitAction"],
    getSnapshot: vi.fn(async () => ({ state: board, legalResult: legal, seq: nextSnapshotSeq() })),
  });
  useGameStore.setState({
    adapter, gameId: null, gameMode: "ai", gameState: board,
    waitingFor: board.waiting_for, legalActions: legal.actions, autoPassRecommended: true,
    lastCommittedSeq: 0, pendingUndoId: null, aiSeatIds: [],
    stateHistory: [], turnCheckpoints: [], events: [], eventHistory: [], logHistory: [], nextLogSeq: 0,
  });
  return { actions, release: () => { for (const open of gates.splice(0)) open(); } };
}

async function flush() {
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

const initialMode = usePreferencesStore.getState().priorityPassingMode;
const initialSpeed = usePreferencesStore.getState().animationSpeedMultiplier;

beforeEach(() => {
  abandonPendingDispatches();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ priorityPassingMode: "Standard", animationSpeedMultiplier: 0 });
});

afterEach(() => {
  abandonPendingDispatches();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ priorityPassingMode: initialMode, animationSpeedMultiplier: initialSpeed });
});

describe("isAutomaticPassInFlight over the real dispatch pipeline", () => {
  it("is false before, true while the automatic pass's reply is held, and false once it came", async () => {
    const { actions, release } = seed();
    expect(isAutomaticPassInFlight()).toBe(false);

    const pass = dispatchAction(PASS, 0, { automated: true });
    await flush();
    expect(actions).toEqual([PASS]);
    expect(isAutomaticPassInFlight()).toBe(true);

    release();
    await pass;
    expect(isAutomaticPassInFlight()).toBe(false);
  });

  it("is false while the automatic pass only waits in the queue behind an action whose reply is held", async () => {
    const { actions, release } = seed();
    const first = dispatchAction({ type: "SetPhaseStops", data: { stops: [] } }, 0);
    await flush();
    expect(actions.map((action) => action.type)).toEqual(["SetPhaseStops"]);

    let passSettled = false;
    const pass = dispatchAction(PASS, 0, { automated: true }).then(() => { passSettled = true; });
    await flush();
    // Admitted and queued: it has not reached the adapter, nor settled as a refusal.
    expect(passSettled).toBe(false);
    expect(actions.map((action) => action.type)).toEqual(["SetPhaseStops"]);
    expect(isAutomaticPassInFlight()).toBe(false);

    abandonPendingDispatches();
    release();
    await first;
    await pass;
  });
});
