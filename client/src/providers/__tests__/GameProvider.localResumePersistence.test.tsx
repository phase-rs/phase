import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { WasmAdapter } from "../../adapter/wasm-adapter";
import { audioManager } from "../../audio/AudioManager";
import { GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX } from "../../constants/storage";
import type { LocalResumeWireResult, PhaseStop, RestoredStackAutomationPresentation } from "../../adapter/types";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { mockLocalPosition } from "../../test/factories/engineAdapterFactory";
import { buildGameState, buildLegalActionsResult } from "../../test/factories/gameStateFactory";
import { GameProvider } from "../GameProvider";

const io = vi.hoisted(() => ({
  records: new Map<string, unknown>(),
  get: vi.fn(),
  set: vi.fn(),
  setMany: vi.fn(),
  del: vi.fn(),
  shared: vi.fn(),
  draftLifecycle: vi.fn(),
  draftRun: vi.fn(),
  controllerStart: vi.fn(),
  controllerDispose: vi.fn(),
}));

vi.mock("idb-keyval", () => ({
  createStore: () => ({}),
  get: io.get,
  set: io.set,
  setMany: io.setMany,
  del: io.del,
}));

vi.mock("../../adapter/wasm-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/wasm-adapter")>(),
  getSharedAdapter: io.shared,
}));

vi.mock("../../services/quickDraftPersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/quickDraftPersistence")>(),
  inspectActiveQuickDraftLifecycle: io.draftLifecycle,
  loadDraftRun: io.draftRun,
}));

vi.mock("../../services/nativeEngine", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/nativeEngine")>(),
  canAttemptNativeEngine: () => false,
}));

vi.mock("../../game/controllers/gameLoopController", () => ({
  createGameLoopController: () => ({ start: io.controllerStart, dispose: io.controllerDispose }),
}));

vi.mock("../../audio/AudioManager", () => ({ audioManager: { setContext: vi.fn() } }));
vi.mock("../../hooks/useGameplayPreferencesSync", () => ({ useGameplayPreferencesSync: () => {} }));

const resumePresentation: RestoredStackAutomationPresentation = {
  outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [],
};

function installBackend(backend: { resumeLocalGame: ReturnType<typeof vi.fn> }) {
  const adapter = new WasmAdapter();
  const resetGame = vi.fn().mockResolvedValue(undefined);
  const dispose = vi.fn();
  Object.assign(adapter, {
    initialized: true,
    cardDbLoaded: true,
    engine: { ...backend, resetGame, dispose },
  });
  io.shared.mockReturnValue(adapter);
  return { adapter, resetGame };
}

function outcome(turnNumber: number, save: "valid" | "empty" | "rejected", eligible: number[] = []): LocalResumeWireResult {
  const state = buildGameState({ turn_number: turnNumber });
  const localPosition = mockLocalPosition(state);
  return {
    snapshot: { state, localPosition, legalResult: buildLegalActionsResult() },
    presentation: resumePresentation,
    eligible,
    persistence: save === "rejected"
      ? { kind: "failed", message: "engine export rejected" }
      : {
          kind: "captured",
          captured: {
            kind: "captured", context: localPosition,
            json: save === "empty" ? "" : JSON.stringify({ state, precast_shortcut_runtime: null }),
          },
        },
  };
}

describe("local GameProvider resume with usable installed state", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    sessionStorage.clear();
    io.records.clear();
    io.get.mockReset().mockImplementation(async (key: string) => io.records.get(key));
    io.set.mockReset().mockImplementation(async (key: string, value: unknown) => { io.records.set(key, value); });
    io.setMany.mockReset().mockImplementation(async (entries: [string, unknown][]) => {
      for (const [key, value] of entries) io.records.set(key, value);
    });
    useGameStore.getState().reset();
    useAppNotificationStore.getState().clearNotification();
    usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [] });
    useUiStore.setState({ fullControl: false });
  });

  afterEach(() => {
    cleanup();
  });

  it.each([
    { branch: "ordinary", failure: "rejected" },
    { branch: "ordinary", failure: "empty" },
    { branch: "ordinary", failure: "write" },
    { branch: "draft", failure: "write" },
  ] as const)("continues the $branch game after $failure persistence", async ({ branch, failure }) => {
    const gameId = "retained-game";
    const saved = { state: buildGameState({ turn_number: 4 }), precast_shortcut_runtime: null };
    const savedKey = GAME_KEY_PREFIX + gameId;
    const checkpointsKey = GAME_CHECKPOINTS_PREFIX + gameId;
    const legacy = [{ state: buildGameState({ turn_number: 3 }) }];
    io.records.set(savedKey, saved);
    if (branch === "draft") io.records.set(checkpointsKey, legacy);
    const backend = { resumeLocalGame: vi.fn().mockResolvedValue(outcome(5, failure === "write" ? "valid" : failure)) };
    if (failure === "write") io[branch === "draft" ? "setMany" : "set"].mockRejectedValueOnce(new Error("quota exceeded"));
    const { adapter } = installBackend(backend);
    const requirements = adapter as unknown as { requireCardDb(): Promise<void> };
    let releaseCardDb!: () => void;
    const prepare = vi.spyOn(requirements, "requireCardDb").mockImplementationOnce(() =>
      new Promise<void>((resolve) => { releaseCardDb = resolve; }));
    const init = vi.spyOn(adapter, "initializeGame");
    const onResumeReset = vi.fn();
    const onNoDeck = vi.fn();

    if (branch === "draft") {
      io.draftLifecycle.mockResolvedValue({ id: "draft", setCode: "TST", phase: "playing", currentGameId: gameId });
      const opponentDeck = ["Swamp"];
      io.draftRun.mockResolvedValue({
        format: "run", results: [], playerDeck: ["Island"], opponentDeck, usedBotSeats: [1],
        activeMatch: { draftId: "draft", gameId, format: "run", resultCountAtLaunch: 0, botSeat: 1, opponentDeck },
      });
      sessionStorage.setItem("phase:draft-deck:" + gameId, "{}");
    }

    render(<GameProvider gameId={gameId} mode="ai" source={branch === "draft" ? "draft" : undefined}
      draftId={branch === "draft" ? "draft" : undefined} onResumeReset={onResumeReset} onNoDeck={onNoDeck}><div /></GameProvider>);

    await waitFor(() => expect(prepare).toHaveBeenCalledOnce());
    expect(useGameStore.getState().gameState).toBeNull();
    expect(backend.resumeLocalGame).not.toHaveBeenCalled();
    const phaseStops: PhaseStop[] = [{ phase: "End", scope: "OpponentsTurns" }];
    await act(async () => {
      usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows", phaseStops });
      useUiStore.setState({ fullControl: branch === "ordinary" });
      releaseCardDb();
    });
    await waitFor(() => expect(io.controllerStart).toHaveBeenCalledOnce());
    expect(audioManager.setContext).toHaveBeenCalledWith("battlefield");
    expect(backend.resumeLocalGame).toHaveBeenCalledExactlyOnceWith(
      JSON.stringify(saved), branch === "draft" ? legacy.map((point) => JSON.stringify(point)) : [], 0, undefined,
      { priorityPassingMode: branch === "ordinary" ? "FullControl" : "SkipLowUseWindows", phaseStops },
    );
    expect(useGameStore.getState().gameState?.turn_number).toBe(5);
    expect(useAppNotificationStore.getState().notification?.title).toMatch(/\S/);
    expect(useAppNotificationStore.getState().expiresAt).toBeGreaterThan(Date.now());
    expect(io.records.get(savedKey)).toEqual(saved);
    expect(io.records.get(checkpointsKey)).toEqual(branch === "draft" ? legacy : undefined);
    expect(io.del).not.toHaveBeenCalled();
    expect(init).not.toHaveBeenCalled();
    expect(onResumeReset).not.toHaveBeenCalled();
    expect(onNoDeck).not.toHaveBeenCalled();
    if (branch === "draft") expect(sessionStorage.getItem("phase:draft-deck:" + gameId)).toBeNull();
  });

  it.each([false, true])("retires a provider with no published adapter (successor: %s)", async (successor) => {
    const gameId = "before-physical-post";
    const savedKey = GAME_KEY_PREFIX + gameId;
    const existing = { state: buildGameState({ turn_number: 4 }) };
    io.records.set(savedKey, existing);
    const backend = { resumeLocalGame: vi.fn().mockResolvedValue(outcome(6, "valid")) };
    const { adapter, resetGame } = installBackend(backend);
    const requirements = adapter as unknown as { requireCardDb(): Promise<void> };
    const requireCardDb = requirements.requireCardDb.bind(adapter);
    let releaseOld!: () => void;
    const oldPreparation = vi.fn(() => new Promise<void>((resolve) => { releaseOld = resolve; }));
    const prepare = vi.spyOn(requirements, "requireCardDb").mockImplementationOnce(async () => {
      await requireCardDb();
      await oldPreparation();
    });
    const first = render(<GameProvider gameId={gameId} mode="local"><div /></GameProvider>);
    await waitFor(() => expect(oldPreparation).toHaveBeenCalledOnce());
    expect(useGameStore.getState().adapter).toBeNull();
    expect(backend.resumeLocalGame).not.toHaveBeenCalled();
    first.unmount();
    expect(resetGame).toHaveBeenCalledOnce();

    if (successor) {
      render(<GameProvider gameId={gameId} mode="local" difficulty="Hard"><div /></GameProvider>);
      await waitFor(() => expect(io.controllerStart).toHaveBeenCalledOnce());
      expect(backend.resumeLocalGame).toHaveBeenCalledOnce();
    }
    releaseOld();
    await oldPreparation.mock.results[0]?.value;
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(prepare).toHaveBeenCalledTimes(successor ? 2 : 1);
    expect(backend.resumeLocalGame).toHaveBeenCalledTimes(successor ? 1 : 0);
    expect(io.controllerStart).toHaveBeenCalledTimes(successor ? 1 : 0);
    expect(useGameStore.getState().adapter).toBe(successor ? adapter : null);
    expect(io.records.get(savedKey)).toMatchObject({ state: { turn_number: successor ? 6 : 4 } });
    expect(resetGame).toHaveBeenCalledOnce();
  });

  it.each(["same", "distinct"] as const)("preserves the successor with a %s game ID while the canceled resume waits on its write", async (route) => {
    const gameId = "first-save";
    const successorId = route === "same" ? gameId : "second-save";
    const savedKey = GAME_KEY_PREFIX + gameId;
    const original = { state: buildGameState({ turn_number: 4 }) };
    io.records.set(savedKey, original);
    io.records.set(GAME_KEY_PREFIX + successorId, original);
    const old = outcome(5, "valid");
    const next = outcome(6, "valid");
    const backend = { resumeLocalGame: vi.fn().mockResolvedValueOnce(old).mockResolvedValueOnce(next) };
    installBackend(backend);

    let releaseWrite!: () => void;
    const tombstoneRead = vi.fn(() => new Promise((resolve) => {
      releaseWrite = () => resolve(undefined);
    }));
    let blocked = false;
    io.get.mockImplementation(async (key: string) => {
      if (!blocked && key === "phase-full-terminal-cleanup:" + gameId) {
        blocked = true;
        return tombstoneRead();
      }
      return io.records.get(key);
    });
    const app = render(<GameProvider gameId={gameId} mode="local"><div /></GameProvider>);
    await waitFor(() => expect(tombstoneRead).toHaveBeenCalledOnce());
    app.rerender(<GameProvider gameId={successorId} mode="local" difficulty="Hard"><div /></GameProvider>);
    await waitFor(() => expect(backend.resumeLocalGame).toHaveBeenCalledTimes(2));
    if (route === "same") expect(io.controllerStart).not.toHaveBeenCalled();
    releaseWrite();

    await waitFor(() => expect(io.controllerStart).toHaveBeenCalledOnce());
    expect(useGameStore.getState().gameState?.turn_number).toBe(6);
    expect(io.set).toHaveBeenCalledOnce();
    expect(io.records.get(GAME_KEY_PREFIX + successorId)).toMatchObject({ state: { turn_number: 6 } });
    if (route === "distinct") expect(io.records.get(savedKey)).toEqual(original);
    expect(useAppNotificationStore.getState().notification).toBeNull();
  });
});
