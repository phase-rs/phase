import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  nextSnapshotSeq,
  type ContestState,
  type EngineAdapter,
  type GameEvent,
  type LegalActionsResult,
} from "../../../adapter/types.ts";
import { claimEngine, currentEngineClaim } from "../../../stores/engineRecoveryGate.ts";
import { useContestStore } from "../../../stores/contestStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState, buildLegalActionsResult } from "../../../test/factories/gameStateFactory.ts";
import { ContestOverlay } from "../ContestOverlay.tsx";

vi.mock("../../../game/dispatch", () => ({ dispatchAction: vi.fn() }));

const CONTEST: ContestState = {
  id: 1,
  kind: "Staring",
  phase: "Active",
  config: {
    countdown_ms: 3000,
    inactivity_timeout_ms: 2000,
    reconnect_grace_ms: 10000,
    settle_window_ms: 150,
    max_active_ms: 300000,
  },
  contestants: [
    { player: 0, clicks: 0, last_activity_ms: 0, last_seq: null, connection: "Connected" },
    { player: 1, clicks: 0, last_activity_ms: 0, last_seq: null, connection: "Connected" },
  ],
  clock_ms: 1000,
  go_at_ms: 1000,
};
const LEGAL = buildLegalActionsResult({ actions: [] }) as LegalActionsResult;
const MARKER_EVENT = { type: "PriorityPassed", data: { player_id: 0 } } as unknown as GameEvent;
const TICK_MS = 50;

function install(driveContest: EngineAdapter["driveContest"]) {
  const adapter = {
    driveContest,
    getSnapshot: vi.fn(async () => ({ state: buildGameState({ turn_number: 4 }), legalResult: LEGAL, seq: nextSnapshotSeq() })),
  } as unknown as EngineAdapter;
  useGameStore.setState({
    gameMode: "ai",
    adapter,
    gameState: buildGameState({ turn_number: 3 }),
    gameSessionGeneration: 8801,
    events: [],
    waitingFor: { type: "PhysicalContest", data: { contest: CONTEST, source_id: 7 } },
  });
  return adapter;
}

describe("the local contest host while the engine changes hands", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    useContestStore.getState().reset();
    useGameStore.setState({ engineRecoverySession: null, engineRecoveryClaim: null });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    useGameStore.setState({ waitingFor: null, adapter: null, events: [], engineRecoverySession: null, engineRecoveryClaim: null });
  });

  it("drives and publishes nothing while a recovery restores a save", async () => {
    const drive = vi.fn(async () => ({ step: "Updated", events: [MARKER_EVENT], log_entries: [] }));
    install(drive as unknown as EngineAdapter["driveContest"]);
    useGameStore.setState({ engineRecoverySession: 8801, engineRecoveryClaim: currentEngineClaim() });
    render(<ContestOverlay />);

    await act(async () => { await vi.advanceTimersByTimeAsync(TICK_MS * 4); });

    expect(drive).not.toHaveBeenCalled();
    expect(useGameStore.getState().events).toEqual([]);
  });

  it("drops a transition that a takeover overtook before it was committed", async () => {
    let finish!: (value: unknown) => void;
    const drive = vi.fn(() => new Promise((resolve) => { finish = resolve; }));
    install(drive as unknown as EngineAdapter["driveContest"]);
    render(<ContestOverlay />);
    await act(async () => { await vi.advanceTimersByTimeAsync(TICK_MS); });
    expect(drive).toHaveBeenCalledOnce();

    // A checkpoint restore keeps the adapter and the generation.
    claimEngine();
    await act(async () => {
      finish({ step: "Updated", events: [MARKER_EVENT], log_entries: [] });
      await vi.advanceTimersByTimeAsync(TICK_MS * 2);
    });

    expect(useGameStore.getState().events).toEqual([]);
    expect(useGameStore.getState().gameState?.turn_number).toBe(3);
  });
});
