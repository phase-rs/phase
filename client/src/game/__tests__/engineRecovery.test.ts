import { beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineSnapshot, LocalResumeInstall } from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { getLocalGameBinding, useGameStore } from "../../stores/gameStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameState, buildLegalActionsResult } from "../../test/factories/gameStateFactory";
import { attemptStateRehydrate, onEngineLost, routePanic } from "../engineRecovery";
import { restoreGameState } from "../dispatch";

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  set: vi.fn().mockResolvedValue(undefined),
  setMany: vi.fn().mockResolvedValue(undefined),
}));

import { set as idbSet } from "idb-keyval";

const presentation = { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] } as const;

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((finish) => { resolve = finish; });
  return { promise, resolve };
}

function pair(turn: number, installation: string): EngineSnapshot {
  const state = buildGameState({ turn_number: turn });
  return {
    state,
    legalResult: buildLegalActionsResult(),
    localPosition: mockLocalPosition(state, installation),
    seq: nextSnapshotSeq(),
  };
}

function installed(snapshot: EngineSnapshot, positionUnchanged = true): LocalResumeInstall {
  return {
    kind: "installed",
    result: {
      snapshot, positionUnchanged, presentation: { ...presentation, logEntries: [] }, eligible: [],
      persistence: { kind: "captured", captured: { state: snapshot.state } },
    },
  };
}

async function setup() {
  const a = pair(3, "installed-A");
  const resume = vi.fn().mockResolvedValueOnce(installed(a));
  const adapter = buildEngineAdapterMock(a.state, {
    mutateLocal: vi.fn(), resumeLocalGame: resume,
  });
  useGameStore.setState({ gameMode: "local" });
  await useGameStore.getState().resumeGame("owned-game", adapter, { state: a.state });
  const binding = getLocalGameBinding();
  expect(binding).toBeDefined();
  return { a, adapter, binding: binding!, resume };
}

describe("engine recovery session fencing", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useGameStore.getState().reset();
  });

  it("retires a pending same-adapter automatic recovery after explicit import", async () => {
    const { a, adapter, binding, resume } = await setup();
    const recovering = deferred<LocalResumeInstall>();
    resume.mockReturnValueOnce(recovering.promise);
    const recovery = attemptStateRehydrate(binding);
    expect(resume.mock.calls[1][0]).toEqual({ state: a.state });
    expect(resume.mock.calls[1][3]).toEqual({ installation: "installed-A" });

    const b = pair(8, "imported-B");
    adapter.getSnapshot.mockResolvedValueOnce(b);
    await expect(restoreGameState(b.state, { source: "external" })).resolves.toBeNull();
    recovering.resolve(installed(pair(4, "recovered-A"), false));

    await expect(recovery).resolves.toEqual({ kind: "superseded" });
    expect(useGameStore.getState().gameState).toBe(b.state);
    expect(getLocalGameBinding()?.installation).toBe("imported-B");
    expect(useGameStore.getState().restoredStackAutomation).toBeNull();
  });

  it("uses already bound trusted bytes and reports an exact ordinary retry position only after installation", async () => {
    const { a, binding, resume } = await setup();
    const recovered = pair(3, "restored-A");
    resume.mockResolvedValueOnce(installed(recovered));
    const outcome = await attemptStateRehydrate(binding);
    expect(outcome).toMatchObject({ kind: "installed", retryPosition: recovered.localPosition?.position });
    expect(resume.mock.calls[1][0]).toEqual({ state: a.state });
    expect(useGameStore.getState().gameSessionGeneration).not.toBe(binding.generation);
    expect(useGameStore.getState().gameState).toBe(recovered.state);
    expect(getLocalGameBinding()?.installation).toBe("restored-A");
  });

  it("keeps a live owned position on a healthy recovery read", async () => {
    const { a, binding, resume } = await setup();
    const healthy = pair(a.state.turn_number, "installed-A");
    resume.mockResolvedValueOnce({ kind: "current", snapshot: healthy });
    await expect(attemptStateRehydrate(binding)).resolves.toMatchObject({ kind: "current" });
    expect(getLocalGameBinding()).toBe(binding);
    expect(useGameStore.getState().gameSessionGeneration).toBe(binding.generation);
  });

  it("does not substitute older or viewer state when the latest position has no trusted capture", async () => {
    const { binding, resume } = await setup();
    binding.trusted = undefined;
    resume.mockResolvedValueOnce({ kind: "failed" });
    const writes = vi.mocked(idbSet).mock.calls.length;
    const lost = vi.fn();
    const unsubscribe = onEngineLost(lost);
    try {
      await routePanic("current-loss", "panic", binding);
      expect(resume.mock.calls[1][0]).toBeNull();
      expect(vi.mocked(idbSet).mock.calls.length).toBe(writes);
      expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "current-loss", panic: "panic" });
    } finally {
      unsubscribe();
    }
  });
});
