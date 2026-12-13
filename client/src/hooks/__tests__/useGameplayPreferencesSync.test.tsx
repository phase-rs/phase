import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameState, ViewerInteraction } from "../../adapter/types";
import { dispatchActionForGameSession } from "../../game/dispatch";
import { useGameplayPreferencesSync } from "../useGameplayPreferencesSync";
import {
  effectivePriorityPassingMode,
  selectPriorityMode,
} from "../../stores/effectivePriorityPassingMode";
import {
  nextGameSessionGeneration,
  useGameStore,
} from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";

vi.mock("../../game/dispatch", () => ({ dispatchActionForGameSession: vi.fn() }));

const adapter = {} as EngineAdapter;
const gameState = {} as GameState;

const engineState = (modes?: GameState["priority_passing_modes"], board: Partial<GameState> = {}) =>
  ({ priority_passing_modes: modes, players: [], ...board }) as GameState;

/** P0's seat at expiry boundary `count`. */
const atBoundary = (count: number) =>
  [{ id: 0, auto_pass_boundary: count }] as unknown as GameState["players"];

/** The priority modes sent, in order. */
const modeSends = () =>
  vi.mocked(dispatchActionForGameSession).mock.calls.flatMap(([action]) =>
    action.type === "SetPriorityPassingMode" ? [action.data.mode] : [],
  );

const frozen = (preferencesFrozen: boolean) =>
  ({
    waitingForKind: { simultaneous: null, terminal: false, code: "shortcut", preferencesFrozen },
  }) as ViewerInteraction;

describe("useGameplayPreferencesSync", () => {
  beforeEach(() => {
    vi.mocked(dispatchActionForGameSession).mockReset().mockResolvedValue(true);
    usePreferencesStore.setState({
      phaseStops: [],
      priorityPassingMode: "Standard",
      unCardActionsEnabled: false,
    });
    useGameStore.setState({
      adapter: null,
      gameState: null,
      engineCommitEpoch: 0,
      gameSessionGeneration: nextGameSessionGeneration(),
      viewerInteraction: null,
      gameMode: null,
      priorityModeRequest: null,
      priorityPick: null,
      gameId: null,
    });
  });

  afterEach(() => cleanup());

  /** A connected game on the saved `base`, with the first sync finished. */
  async function connect(base: "Standard" | "FullControl" = "Standard", engine: EngineAdapter = adapter) {
    usePreferencesStore.setState({ priorityPassingMode: base });
    useGameStore.setState({ adapter: engine, gameState: engineState(), engineCommitEpoch: 1 });
    renderHook(() => useGameplayPreferencesSync());
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3));
  }

  it("sends a picked Auto-pass once, after the base mode, and not again when the engine ends it", async () => {
    await connect("FullControl");

    act(() => selectPriorityMode("AutoPass"));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    expect(modeSends()).toEqual(["FullControl", "AutoPass"]);
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");

    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    expect(effectivePriorityPassingMode()).toBe("AutoPass");
    act(() => useGameStore.setState({ gameState: engineState({ 0: "FullControl" }), engineCommitEpoch: 3 }));
    await act(async () => {});

    expect(effectivePriorityPassingMode()).toBe("FullControl");
    expect(modeSends()).toEqual(["FullControl", "AutoPass"]);
  });

  it("does not send Auto-pass again when the engine ended it while the client was away", async () => {
    await connect();
    act(() => selectPriorityMode("AutoPass"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass"]));

    act(() => useGameStore.setState({
      gameSessionGeneration: nextGameSessionGeneration(),
      gameState: engineState(),
      engineCommitEpoch: 2,
    }));

    await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass", "Standard"]));
    expect(effectivePriorityPassingMode()).toBe("Standard");
  });

  it("sends no mode while the engine holds Auto-pass, then the preference once it ends", async () => {
    usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
    useGameStore.setState({
      adapter,
      gameState: engineState({ 0: "AutoPass" }),
      engineCommitEpoch: 1,
      rewindCount: 0,
    });
    renderHook(() => useGameplayPreferencesSync());
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(2));

    act(() => useGameStore.setState({ rewindCount: 1 }));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
    expect(modeSends()).toEqual([]);

    act(() => useGameStore.setState({ gameState: engineState(), engineCommitEpoch: 2 }));
    await waitFor(() => expect(modeSends()).toEqual(["FullControl"]));
  });

  it.each<[string, () => Promise<boolean>]>([
    ["throws", () => Promise.reject(new Error("lost"))],
    ["resolves unapplied", () => Promise.resolve(false)],
  ])("never restores a handed-off pick whose dispatch %s", async (_label, outcome) => {
    vi.mocked(dispatchActionForGameSession).mockImplementation((action) =>
      action.type === "SetPriorityPassingMode" && action.data.mode === "AutoPass"
        ? outcome()
        : Promise.resolve(true),
    );
    await connect();

    act(() => selectPriorityMode("AutoPass"));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    expect(effectivePriorityPassingMode()).toBe("Standard");

    act(() => useGameStore.setState({ gameSessionGeneration: nextGameSessionGeneration(), engineCommitEpoch: 2 }));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass", "Standard"]));
  });

  it.each(["FullControl", "Standard"] as const)(
    "sends %s picked while Auto-pass is in flight, after it",
    async (base) => {
      let finish!: () => void;
      vi.mocked(dispatchActionForGameSession).mockImplementation((action) =>
        action.type === "SetPriorityPassingMode" && action.data.mode === "AutoPass"
          ? new Promise<boolean>((resolve) => { finish = () => resolve(true); })
          : Promise.resolve(true),
      );
      await connect();
      act(() => selectPriorityMode("AutoPass"));
      await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass"]));

      // The engine applies the pick: its published state shows Auto-pass, so the
      // ordinary base-mode sync stands aside and only the explicit exit can send.
      act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
      act(() => selectPriorityMode(base));
      expect(effectivePriorityPassingMode()).toBe(base);
      await act(async () => finish());

      await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
      expect(modeSends()).toEqual(["Standard", "AutoPass", base]);
    },
  );

  it("ends an acknowledged Auto-pass the last board does not show yet when the saved mode is picked again", async () => {
    await connect();
    // The engine accepts the pick, but the board that would show it is withheld.
    act(() => selectPriorityMode("AutoPass"));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    expect(modeSends()).toEqual(["Standard", "AutoPass"]);

    // The saved mode is already Normal and the board still says Normal: the pick must still be sent.
    act(() => selectPriorityMode("Standard"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass", "Standard"]));

    // The board that arrives later shows the engine back on Normal and sends nothing more.
    act(() => useGameStore.setState({ gameState: engineState(), engineCommitEpoch: 2 }));
    await act(async () => {});
    expect(modeSends()).toEqual(["Standard", "AutoPass", "Standard"]);
  });

  it("ends a live Auto-pass on a Normal pick although the preference cannot be stored", async () => {
    await connect("FullControl");
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});
    const full = vi.spyOn(localStorage, "setItem").mockImplementation(() => {
      throw new DOMException("full", "QuotaExceededError");
    });
    const warned = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      act(() => selectPriorityMode("Standard"));

      await waitFor(() => expect(modeSends().at(-1)).toBe("Standard"));
    } finally {
      full.mockRestore();
      warned.mockRestore();
    }
  });

  it("sends the preference again when it moved back while an explicit base pick was in flight", async () => {
    let finish!: () => void;
    vi.mocked(dispatchActionForGameSession).mockImplementation((action) =>
      action.type === "SetPriorityPassingMode" && action.data.mode === "FullControl"
        ? new Promise<boolean>((resolve) => { finish = () => resolve(true); })
        : Promise.resolve(true),
    );
    await connect();
    act(() => selectPriorityMode("AutoPass"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass"]));
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));

    act(() => selectPriorityMode("FullControl"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass", "FullControl"]));
    // Reset All puts the saved mode back to Normal while that send is in flight.
    act(() => usePreferencesStore.setState({ priorityPassingMode: "Standard" }));
    act(() => useGameStore.setState({ gameState: engineState({ 0: "FullControl" }), engineCommitEpoch: 3 }));
    await act(async () => finish());

    await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass", "FullControl", "Standard"]));
  });

  it("holds a pick while preferences are frozen, and drops it for a new game", async () => {
    useGameStore.setState({ viewerInteraction: frozen(true) });
    useGameStore.setState({ adapter, gameState: engineState(), engineCommitEpoch: 1 });
    renderHook(() => useGameplayPreferencesSync());
    act(() => selectPriorityMode("AutoPass"));
    await act(async () => {});
    expect(dispatchActionForGameSession).not.toHaveBeenCalled();

    act(() => useGameStore.setState({ viewerInteraction: frozen(false), engineCommitEpoch: 2 }));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass"]));

    act(() => useGameStore.setState({ viewerInteraction: frozen(true), engineCommitEpoch: 3 }));
    act(() => selectPriorityMode("AutoPass"));
    act(() => useGameStore.setState({
      gameSessionGeneration: nextGameSessionGeneration(),
      viewerInteraction: frozen(false),
      engineCommitEpoch: 4,
    }));

    await waitFor(() => expect(modeSends()).toEqual(["Standard", "AutoPass", "Standard"]));
    expect(useGameStore.getState().priorityModeRequest).toBeNull();
  });

  it("waits for an installed snapshot, dedupes, and resends for a fresh lifecycle", async () => {
    renderHook(() => useGameplayPreferencesSync());

    act(() => {
      useGameStore.setState({ adapter });
    });
    expect(dispatchActionForGameSession).not.toHaveBeenCalled();

    act(() => {
      useGameStore.setState({ gameState, engineCommitEpoch: 1 });
    });
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3));
    expect(dispatchActionForGameSession).toHaveBeenNthCalledWith(
      1,
      { type: "SetPhaseStops", data: { stops: [] } },
      adapter,
      expect.any(Number),
    );
    expect(dispatchActionForGameSession).toHaveBeenNthCalledWith(
      2,
      { type: "SetPriorityPassingMode", data: { mode: "Standard" } },
      adapter,
      expect.any(Number),
    );
    expect(dispatchActionForGameSession).toHaveBeenNthCalledWith(
      3,
      { type: "UnAction", data: { action: { type: "SetEnabled", data: { enabled: false } } } },
      adapter,
      expect.any(Number),
    );

    act(() => {
      useGameStore.setState({ engineCommitEpoch: 2 });
    });
    expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3);

    act(() => {
      usePreferencesStore.getState().setPhaseStops([]);
      usePreferencesStore.getState().setPriorityPassingMode("Standard");
    });
    expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3);

    act(() => usePreferencesStore.getState().setPriorityPassingMode("SkipLowUseWindows"));
    await waitFor(() => {
      expect(dispatchActionForGameSession).toHaveBeenLastCalledWith(
        { type: "SetPriorityPassingMode", data: { mode: "SkipLowUseWindows" } },
        adapter,
        expect.any(Number),
      );
      expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4);
    });

    const firstGeneration = useGameStore.getState().gameSessionGeneration;
    act(() => {
      useGameStore.setState({ gameSessionGeneration: nextGameSessionGeneration() });
    });
    expect(useGameStore.getState().gameSessionGeneration).toBeGreaterThan(firstGeneration);
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(7));

    const secondGeneration = useGameStore.getState().gameSessionGeneration;
    act(() => {
      useGameStore.setState({ gameSessionGeneration: nextGameSessionGeneration() });
    });
    expect(useGameStore.getState().gameSessionGeneration).toBeGreaterThan(secondGeneration);
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(10));
  });

  // A restore (undo, an approved takeback, a debug restore of the same game)
  // puts back an engine state from before some sends, and keeps the session.
  it("sends every preference again after a rewind, including one a rewind overtakes", async () => {
    useGameStore.setState({ adapter, gameState, engineCommitEpoch: 1, rewindCount: 0 });
    renderHook(() => useGameplayPreferencesSync());
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3));

    // A mode change is still being sent when the game is rewound.
    let finishSend!: () => void;
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { finishSend = () => resolve(true); }),
    );
    act(() => usePreferencesStore.getState().setPriorityPassingMode("SkipLowUseWindows"));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
    act(() => useGameStore.setState({ rewindCount: 1 }));
    await act(async () => finishSend());

    // All three go again, onto the rewound game, and only once.
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(7));
    expect(vi.mocked(dispatchActionForGameSession).mock.calls.slice(4).map(([action]) => action)).toEqual([
      { type: "SetPhaseStops", data: { stops: [] } },
      { type: "SetPriorityPassingMode", data: { mode: "SkipLowUseWindows" } },
      { type: "UnAction", data: { action: { type: "SetEnabled", data: { enabled: false } } } },
    ]);
    act(() => useGameStore.setState({ engineCommitEpoch: 2 }));
    expect(dispatchActionForGameSession).toHaveBeenCalledTimes(7);
  });

  it("retries rejected sends without duplicating successful preferences", async () => {
    vi.mocked(dispatchActionForGameSession)
      .mockRejectedValueOnce(new Error("transient"))
      .mockResolvedValue(true);
    useGameStore.setState({ adapter, gameState, engineCommitEpoch: 1 });
    renderHook(() => useGameplayPreferencesSync());

    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(1));

    act(() => usePreferencesStore.getState().setPhaseStops([]));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
    expect(dispatchActionForGameSession).toHaveBeenNthCalledWith(
      2,
      { type: "SetPhaseStops", data: { stops: [] } },
      adapter,
      expect.any(Number),
    );
    expect(dispatchActionForGameSession).toHaveBeenNthCalledWith(
      3,
      { type: "SetPriorityPassingMode", data: { mode: "Standard" } },
      adapter,
      expect.any(Number),
    );
    expect(dispatchActionForGameSession).toHaveBeenNthCalledWith(
      4,
      { type: "UnAction", data: { action: { type: "SetEnabled", data: { enabled: false } } } },
      adapter,
      expect.any(Number),
    );

    act(() => usePreferencesStore.getState().setPhaseStops([]));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
  });

  it("does not retry an unapplied gameplay write on a widget drag or resize", async () => {
    const originalLayout = usePreferencesStore.getState().flexLayout;
    const stored = localStorage.getItem("phase-preferences");
    try {
      // A pending retry makes a spurious wake observable despite lastSent.
      useGameStore.setState({ adapter, gameState, engineCommitEpoch: 1 });
      vi.mocked(dispatchActionForGameSession).mockResolvedValueOnce(false);
      renderHook(() => useGameplayPreferencesSync());
      await act(async () => {});
      expect(dispatchActionForGameSession).toHaveBeenCalledTimes(1);

      await act(async () => {
        usePreferencesStore.getState().setFlexWidgetOffset("actionRail", { dx: -180, dy: -140 });
        usePreferencesStore.getState().setFlexScale("actionRail", 1.25);
      });
      expect(dispatchActionForGameSession).toHaveBeenCalledTimes(1);

      act(() => usePreferencesStore.getState().setPriorityPassingMode("FullControl"));
      await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
      expect(modeSends()).toEqual(["FullControl"]);
    } finally {
      usePreferencesStore.setState({ flexLayout: originalLayout });
      if (stored === null) localStorage.removeItem("phase-preferences");
      else localStorage.setItem("phase-preferences", stored);
    }
  });

  it("retries an unavailable preference on the next notification, keeping applied values cached", async () => {
    useGameStore.setState({ adapter, gameState, engineCommitEpoch: 1 });
    vi.mocked(dispatchActionForGameSession)
      .mockResolvedValueOnce(true)
      .mockResolvedValueOnce(false);
    renderHook(() => useGameplayPreferencesSync());
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(2));
    await act(async () => {});
    expect(dispatchActionForGameSession).toHaveBeenCalledTimes(2);

    act(() => useGameStore.setState({ engineCommitEpoch: 2 }));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
    expect(vi.mocked(dispatchActionForGameSession).mock.calls.slice(2).map(([action]) => action)).toEqual([
      { type: "SetPriorityPassingMode", data: { mode: "Standard" } },
      { type: "UnAction", data: { action: { type: "SetEnabled", data: { enabled: false } } } },
    ]);
  });

  it("holds preferences while the engine freezes them, and sends them once it stops", async () => {
    const endStop = { phase: "End", scope: "AllTurns" } as const;
    const offerOpen = (preferencesFrozen: boolean) =>
      ({
        waitingForKind: { simultaneous: null, terminal: false, code: "shortcut", preferencesFrozen },
      }) as ViewerInteraction;
    useGameStore.setState({ adapter, gameState, engineCommitEpoch: 1, viewerInteraction: offerOpen(true) });
    renderHook(() => useGameplayPreferencesSync());

    act(() => usePreferencesStore.getState().setPhaseStops([endStop]));
    act(() => useGameStore.setState({ engineCommitEpoch: 2 }));
    await act(async () => {});
    expect(dispatchActionForGameSession).not.toHaveBeenCalled();

    act(() => useGameStore.setState({ engineCommitEpoch: 3, viewerInteraction: offerOpen(false) }));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3));
    expect(dispatchActionForGameSession).toHaveBeenNthCalledWith(
      1,
      { type: "SetPhaseStops", data: { stops: [endStop] } },
      adapter,
      expect.any(Number),
    );
  });

  it("overrides the synced mode while Full Control is on, and restores it when off", async () => {
    useGameStore.setState({ adapter, gameState, engineCommitEpoch: 1 });
    renderHook(() => useGameplayPreferencesSync());
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3));
    expect(dispatchActionForGameSession).toHaveBeenNthCalledWith(
      2,
      { type: "SetPriorityPassingMode", data: { mode: "Standard" } },
      adapter,
      expect.any(Number),
    );

    // Full Control is one value of the selected priority mode, so choosing it
    // reaches the engine through the same preference subscription.
    act(() => usePreferencesStore.getState().setPriorityPassingMode("FullControl"));
    await waitFor(() => {
      expect(dispatchActionForGameSession).toHaveBeenLastCalledWith(
        { type: "SetPriorityPassingMode", data: { mode: "FullControl" } },
        adapter,
        expect.any(Number),
      );
    });

    // An unrelated UI write must not re-dispatch the standing mode.
    const callsAfterOverride = vi.mocked(dispatchActionForGameSession).mock.calls.length;
    act(() => useUiStore.setState({ selectedCardIds: [] }));
    expect(dispatchActionForGameSession).toHaveBeenCalledTimes(callsAfterOverride);

    act(() => usePreferencesStore.getState().setPriorityPassingMode("Standard"));
    await waitFor(() => {
      expect(dispatchActionForGameSession).toHaveBeenLastCalledWith(
        { type: "SetPriorityPassingMode", data: { mode: "Standard" } },
        adapter,
        expect.any(Number),
      );
    });
  });

  it("leaves the engine on Normal after Full Control is chosen and reverted while its send is in flight", async () => {
    useGameStore.setState({ adapter, gameState, engineCommitEpoch: 1 });
    renderHook(() => useGameplayPreferencesSync());
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3));

    // The engine's mode, as the sends reach it. The Full Control send is held.
    let engineMode = "Standard";
    let releaseFullControl: () => void = () => {};
    vi.mocked(dispatchActionForGameSession).mockImplementation(async (action) => {
      if (action.type !== "SetPriorityPassingMode") return true;
      if (action.data.mode === "FullControl") {
        await new Promise<void>((resolve) => { releaseFullControl = resolve; });
      }
      engineMode = action.data.mode;
      return true;
    });

    act(() => usePreferencesStore.getState().setPriorityPassingMode("FullControl"));
    await waitFor(() => expect(vi.mocked(dispatchActionForGameSession).mock.calls.at(-1)?.[0])
      .toEqual({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }));
    // Back to Normal before the first send returns.
    act(() => usePreferencesStore.getState().setPriorityPassingMode("Standard"));
    await act(async () => { releaseFullControl(); });

    await waitFor(() => expect(engineMode).toBe("Standard"));
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  });

  it("explicitly syncs Un-card actions preference on session start, and updates when toggled", async () => {
    useGameStore.setState({ adapter, gameState, engineCommitEpoch: 1 });
    renderHook(() => useGameplayPreferencesSync());

    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3));
    expect(dispatchActionForGameSession).toHaveBeenNthCalledWith(
      3,
      { type: "UnAction", data: { action: { type: "SetEnabled", data: { enabled: false } } } },
      adapter,
      expect.any(Number),
    );

    act(() => usePreferencesStore.getState().setUnCardActionsEnabled(true));
    await waitFor(() =>
      expect(dispatchActionForGameSession).toHaveBeenLastCalledWith(
        { type: "UnAction", data: { action: { type: "SetEnabled", data: { enabled: true } } } },
        adapter,
        expect.any(Number),
      ),
    );
    expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4);

    act(() => usePreferencesStore.getState().setUnCardActionsEnabled(false));
    await waitFor(() =>
      expect(dispatchActionForGameSession).toHaveBeenLastCalledWith(
        { type: "UnAction", data: { action: { type: "SetEnabled", data: { enabled: false } } } },
        adapter,
        expect.any(Number),
      ),
    );
    expect(dispatchActionForGameSession).toHaveBeenCalledTimes(5);
  });

  it("returns to the base mode picked just before Auto-pass, while the sync was holding that write", async () => {
    await connect("Standard");
    // The engine already holds an Auto-pass; the sync leaves base writes alone then.
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});
    expect(dispatchActionForGameSession).toHaveBeenCalledTimes(3);

    // An earlier preference write is still in flight when Full Control and then
    // Auto-pass are picked: the second pick replaces the first.
    let finishWrite!: () => void;
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { finishWrite = () => resolve(true); }),
    );
    act(() => usePreferencesStore.getState().setPhaseStops([{ phase: "End", scope: "AllTurns" }]));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
    act(() => selectPriorityMode("FullControl"));
    act(() => selectPriorityMode("AutoPass"));
    await act(async () => finishWrite());

    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    // Full Control reaches the engine before the Auto-pass, so it is the mode
    // the engine gives back when that Auto-pass ends.
    expect(modeSends()).toEqual(["Standard", "FullControl", "AutoPass"]);
  });

  it("sends a Normal pick again when an Undo took it off the queue, so the restored game leaves Auto-pass", async () => {
    // A local engine: its preferences wait while an Undo runs.
    await connect("Standard", { mutateLocal: vi.fn() } as unknown as EngineAdapter);
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});

    // The Undo empties the dispatch queue: the pick comes back unapplied while it runs.
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(async () => {
      useGameStore.setState({ pendingUndoId: 1 });
      return false;
    });
    act(() => selectPriorityMode("Standard"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "Standard"]));
    // Put back, not dropped: it waits for the Undo, and the chip still shows the pick.
    expect(useGameStore.getState().priorityModeRequest).toMatchObject({ mode: "Standard", sent: false });
    expect(effectivePriorityPassingMode()).toBe("Standard");

    // The Undo restores a board that still holds the Auto-pass.
    act(() => useGameStore.setState({
      pendingUndoId: null,
      rewindCount: 1,
      gameState: engineState({ 0: "AutoPass" }),
      engineCommitEpoch: 3,
    }));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    expect(modeSends()).toEqual(["Standard", "Standard", "Standard"]);
  });

  it("does not put an Auto-pass pick back after an Undo took it off the queue", async () => {
    await connect("Standard", { mutateLocal: vi.fn() } as unknown as EngineAdapter);
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(async () => {
      useGameStore.setState({ pendingUndoId: 1 });
      return false;
    });
    act(() => selectPriorityMode("AutoPass"));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());

    act(() => useGameStore.setState({
      pendingUndoId: null,
      rewindCount: 1,
      gameState: engineState(),
      engineCommitEpoch: 3,
    }));
    await act(async () => {});
    // The player did not choose Auto-pass again after the Undo.
    expect(modeSends().filter((mode) => mode === "AutoPass")).toEqual(["AutoPass"]);
    expect(useGameStore.getState().priorityModeRequest).toBeNull();
  });

  it("stamps an Auto-pass pick with the expiry boundary it was made on and the base mode saved then", async () => {
    await connect("FullControl");
    act(() => useGameStore.setState({ gameState: engineState(undefined, { players: atBoundary(2) }) }));
    let finishSend!: () => void;
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { finishSend = () => resolve(true); }),
    );
    act(() => selectPriorityMode("AutoPass"));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toMatchObject({
      mode: "AutoPass",
      sent: true,
      boundary: 2,
      base: "FullControl",
    }));
    // The boundary travels with the action, for the engine to check.
    expect(vi.mocked(dispatchActionForGameSession).mock.lastCall?.[0]).toEqual({
      type: "SetPriorityPassingMode",
      data: { mode: "AutoPass", boundary: 2 },
    });
    await act(async () => finishSend());
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
  });

  it("does not send an Auto-pass pick once its owner's boundary passed while the sync was busy", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({ gameState: engineState(undefined, { players: atBoundary(1) }) }));
    let finishWrite!: () => void;
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { finishWrite = () => resolve(true); }),
    );
    act(() => usePreferencesStore.getState().setPhaseStops([{ phase: "End", scope: "AllTurns" }]));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
    act(() => selectPriorityMode("AutoPass"));
    // The last pass of the opponent's turn lands: the owner's turn has begun, and
    // the engine counts it, whatever turn the board shows by now.
    act(() => useGameStore.setState({ gameState: engineState(undefined, { players: atBoundary(2) }) }));
    await act(async () => finishWrite());

    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    expect(modeSends()).toEqual(["Standard"]);
  });

  it("sends an Auto-pass pick when only an opponent's turn began while the sync was busy", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({
      gameState: engineState(undefined, { players: atBoundary(1), turn_number: 3, active_player: 0 }),
    }));
    let finishWrite!: () => void;
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { finishWrite = () => resolve(true); }),
    );
    act(() => usePreferencesStore.getState().setPhaseStops([{ phase: "End", scope: "AllTurns" }]));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
    act(() => selectPriorityMode("AutoPass"));
    act(() => useGameStore.setState({
      gameState: engineState(undefined, { players: atBoundary(1), turn_number: 4, active_player: 1 }),
    }));
    await act(async () => finishWrite());

    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    expect(modeSends()).toEqual(["Standard", "AutoPass"]);
  });

  it("does not install an Auto-pass after its base write waited through the owner's boundary", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({
      gameState: engineState({ 0: "AutoPass" }, { players: atBoundary(1) }),
      engineCommitEpoch: 2,
    }));
    await act(async () => {});
    let finishWrite!: () => void;
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { finishWrite = () => resolve(true); }),
    );
    act(() => usePreferencesStore.getState().setPhaseStops([{ phase: "End", scope: "AllTurns" }]));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
    act(() => selectPriorityMode("FullControl"));
    act(() => selectPriorityMode("AutoPass"));
    // The base write waits behind a pass: when it lands the owner's turn has begun.
    vi.mocked(dispatchActionForGameSession).mockImplementation(async (action) => {
      if (action.type === "SetPriorityPassingMode" && action.data.mode === "FullControl") {
        useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }, { players: atBoundary(2) }) });
      }
      return true;
    });
    await act(async () => finishWrite());

    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    expect(modeSends()).toEqual(["Standard", "FullControl"]);
  });

  it("does not install an Auto-pass whose request was replaced while its base write waited", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});
    let finishWrite!: () => void;
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { finishWrite = () => resolve(true); }),
    );
    act(() => usePreferencesStore.getState().setPhaseStops([{ phase: "End", scope: "AllTurns" }]));
    await waitFor(() => expect(dispatchActionForGameSession).toHaveBeenCalledTimes(4));
    act(() => selectPriorityMode("FullControl"));
    act(() => selectPriorityMode("AutoPass"));
    // The base write is handed off, then the player picks Normal: that request
    // replaces the Auto-pass, which must never reach the engine.
    vi.mocked(dispatchActionForGameSession).mockImplementation(async (action) => {
      if (action.type === "SetPriorityPassingMode" && action.data.mode === "FullControl") {
        selectPriorityMode("Standard");
      }
      return true;
    });
    await act(async () => finishWrite());

    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    expect(modeSends()).not.toContain("AutoPass");
    expect(modeSends().at(-1)).toBe("Standard");
  });

  it("hands the queue a check that the pick is still its request's", async () => {
    await connect("Standard");
    let finishSend!: () => void;
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { finishSend = () => resolve(true); }),
    );
    act(() => selectPriorityMode("AutoPass"));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toMatchObject({ sent: true }));
    const stillWanted = vi.mocked(dispatchActionForGameSession).mock.lastCall?.[4];
    expect(stillWanted?.()).toBe(true);

    // Replaced by another pick: the queued pick is no longer wanted.
    const handedOff = useGameStore.getState().priorityModeRequest;
    useGameStore.setState({
      priorityModeRequest: {
        mode: "Standard",
        generation: useGameStore.getState().gameSessionGeneration,
        sent: false,
      },
    });
    expect(stillWanted?.()).toBe(false);
    // Put back, it is wanted again; with its boundary crossed it is not.
    useGameStore.setState({ priorityModeRequest: handedOff });
    expect(stillWanted?.()).toBe(true);
    useGameStore.setState({ gameState: engineState(undefined, { players: atBoundary(1) }) });
    expect(stillWanted?.()).toBe(false);
    await act(async () => finishSend());
  });

  /** The engine failed under the send: a recovery restores `restored` in a new session. */
  const recoversWith = (restored: GameState) => async () => {
    useGameStore.setState({
      gameSessionGeneration: nextGameSessionGeneration(),
      gameState: restored,
      engineCommitEpoch: useGameStore.getState().engineCommitEpoch + 1,
    });
    return false;
  };

  it("makes a Normal pick good after a recovery restored a board that still holds the Auto-pass it ended", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});
    expect(modeSends()).toEqual(["Standard"]);

    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(recoversWith(engineState({ 0: "AutoPass" })));
    act(() => selectPriorityMode("Standard"));

    // The lost send and, on the restored board, the same pick again without another click.
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "Standard", "Standard"]));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    // Once: a board that keeps showing the Auto-pass does not draw it again.
    act(() => useGameStore.setState({ engineCommitEpoch: 9 }));
    await act(async () => {});
    expect(modeSends()).toEqual(["Standard", "Standard", "Standard"]);
  });

  it("makes a Full Control pick good after a recovery, and returns to it", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});

    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(recoversWith(engineState({ 0: "AutoPass" })));
    act(() => selectPriorityMode("FullControl"));

    await waitFor(() => expect(modeSends()).toEqual(["Standard", "FullControl", "FullControl"]));
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");
  });

  it("makes a Normal pick good once a shortcut offer that refused it closes", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});

    // The offer opens after the hand-off: the engine refuses the write.
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(async () => {
      useGameStore.setState({ viewerInteraction: frozen(true), engineCommitEpoch: 3 });
      return false;
    });
    act(() => selectPriorityMode("Standard"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "Standard"]));
    await act(async () => {});
    // Frozen: nothing more is sent while the offer is open.
    expect(modeSends()).toEqual(["Standard", "Standard"]);

    act(() => useGameStore.setState({ viewerInteraction: frozen(false), engineCommitEpoch: 4 }));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "Standard", "Standard"]));
  });

  it("keeps making a Normal pick good when a shortcut offer refuses the resend too", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});

    // An offer opens after each of the first two hand-offs and refuses the write.
    const refusedByAnOffer = (epoch: number) => async () => {
      useGameStore.setState({ viewerInteraction: frozen(true), engineCommitEpoch: epoch });
      return false;
    };
    vi.mocked(dispatchActionForGameSession)
      .mockImplementationOnce(refusedByAnOffer(3))
      .mockImplementationOnce(refusedByAnOffer(5));
    act(() => selectPriorityMode("Standard"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "Standard"]));

    act(() => useGameStore.setState({ viewerInteraction: frozen(false), engineCommitEpoch: 4 }));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "Standard", "Standard"]));
    await act(async () => {});
    expect(modeSends()).toEqual(["Standard", "Standard", "Standard"]);

    act(() => useGameStore.setState({ viewerInteraction: frozen(false), engineCommitEpoch: 6 }));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "Standard", "Standard", "Standard"]));
  });

  it("makes a later Normal pick good although an earlier exit was taken in the same session", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});

    // The first exit from Auto-pass is taken by the engine.
    act(() => selectPriorityMode("Standard"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "Standard"]));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());

    // A board that holds an Auto-pass again, as a restored checkpoint can: the exit already
    // taken for that pick is not sent a second time.
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 3 }));
    await act(async () => {});
    expect(modeSends()).toEqual(["Standard", "Standard"]);

    // Leaving it with a new pick is refused by a shortcut offer that opens after the hand-off.
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(async () => {
      useGameStore.setState({ viewerInteraction: frozen(true), engineCommitEpoch: 4 });
      return false;
    });
    act(() => selectPriorityMode("Standard"));
    await waitFor(() => expect(modeSends()).toHaveLength(3));
    act(() => useGameStore.setState({ viewerInteraction: frozen(false), engineCommitEpoch: 5 }));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "Standard", "Standard", "Standard"]));
  });

  it("stops sending an unmet exit that the engine keeps refusing", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({ gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});
    vi.mocked(dispatchActionForGameSession).mockImplementation(async () => false);
    act(() => selectPriorityMode("Standard"));
    for (let epoch = 3; epoch < 15; epoch += 1) {
      act(() => useGameStore.setState({ engineCommitEpoch: epoch }));
      await act(async () => {});
    }
    // The connect write, the pick, then three more sends, and no more.
    expect(modeSends()).toEqual(["Standard", "Standard", "Standard", "Standard", "Standard"]);
  });

  it("does not end an Auto-pass the player picked after a base mode, when a recovery restores it", async () => {
    await connect("Standard");
    act(() => selectPriorityMode("FullControl"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "FullControl"]));
    act(() => selectPriorityMode("AutoPass"));
    await waitFor(() => expect(modeSends()).toEqual(["Standard", "FullControl", "AutoPass"]));
    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());

    // A recovery restores a board that holds the Auto-pass: it is the player's.
    act(() => useGameStore.setState({
      gameSessionGeneration: nextGameSessionGeneration(),
      gameState: engineState({ 0: "AutoPass" }),
      engineCommitEpoch: 5,
    }));
    await act(async () => {});
    expect(modeSends().slice(3)).toEqual([]);
  });

  it("does not arm a lost Auto-pass pick again after a recovery", async () => {
    await connect("Standard");
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(recoversWith(engineState()));
    act(() => selectPriorityMode("AutoPass"));

    await waitFor(() => expect(useGameStore.getState().priorityModeRequest).toBeNull());
    await act(async () => {});
    expect(modeSends().filter((mode) => mode === "AutoPass")).toEqual(["AutoPass"]);
  });

  it("leaves an Auto-pass a saved game holds when the player has picked nothing", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({
      gameSessionGeneration: nextGameSessionGeneration(),
      gameState: engineState({ 0: "AutoPass" }),
      engineCommitEpoch: 2,
    }));
    await act(async () => {});
    expect(modeSends()).toEqual(["Standard"]);
  });

  it("does not carry a pick into another game", async () => {
    await connect("Standard");
    act(() => useGameStore.setState({ gameId: "first", gameState: engineState({ 0: "AutoPass" }), engineCommitEpoch: 2 }));
    await act(async () => {});
    vi.mocked(dispatchActionForGameSession).mockImplementationOnce(recoversWith(engineState({ 0: "AutoPass" })));
    act(() => selectPriorityMode("Standard"));
    await waitFor(() => expect(modeSends().length).toBeGreaterThanOrEqual(3));
    const sent = modeSends().length;

    // Another game whose saved state holds an Auto-pass: the earlier pick is not its player's word.
    act(() => useGameStore.setState({
      gameId: "second",
      gameSessionGeneration: nextGameSessionGeneration(),
      gameState: engineState({ 0: "AutoPass" }),
      engineCommitEpoch: 20,
    }));
    await act(async () => {});
    expect(modeSends()).toHaveLength(sent);
  });
});
