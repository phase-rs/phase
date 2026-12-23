import { cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { getSharedAdapter } from "../../adapter/wasm-adapter";
import type { FullTerminalDelivery, FullTerminalRecipient } from "../../services/fullTerminalResult";
import { gameStateFactory } from "../../test/factories/gameStateFactory";

/**
 * The join/spectate origin is carried by the route and handed to
 * `GameProvider` as `serverUrl`. These cases pin the precedence of the four
 * rungs the socket-open site consults: the build override, the server a
 * resumable session was recorded on, the route's origin, and finally this
 * client's hosting server via `detectServerUrl()`.
 */
const {
  adapters,
  adoptLoadedReturnMode,
  acknowledgeFullTerminalDelivery,
  bootstrapFullTerminalDelivery,
  clearWsSession,
  commitFullTerminalDelivery,
  detectServerUrl,
  gameStoreState,
  loadWsSession,
  loadFullTerminalDelivery,
  multiplayerState,
  readFullTerminalResult,
  replaceFullTerminalDelivery,
  tryReconnect,
  useGameStore,
  WebSocketAdapter,
  wsListeners,
} = vi.hoisted(() => {
  const adapters: { serverUrl: string; deck: unknown }[] = [];
  const tryReconnect = vi.fn(() => true);
  const wsListeners: ((event: unknown) => void)[] = [];
  class WebSocketAdapter {
    dispose = vi.fn();
    onEvent = vi.fn((listener: (event: unknown) => void) => {
      wsListeners.push(listener);
      return () => {};
    });
    initialize = vi.fn(async () => {});
    tryReconnect = tryReconnect;

    constructor(serverUrl: string, _mode: string, deck: unknown) {
      adapters.push({ serverUrl, deck });
    }
  }
  const gameStoreState = {
    adapter: null as unknown,
    gameId: null as string | null,
    gameState: null,
    initGame: vi.fn(async () => {}),
    resumeGame: vi.fn(),
    resumeP2PHost: vi.fn(),
    resumeNativeSolo: vi.fn(),
    reset: vi.fn(),
    setEngineMode: vi.fn(),
    setGameMode: vi.fn(),
  };
  const useGameStore = Object.assign(
    vi.fn((selector: (state: typeof gameStoreState) => unknown) => selector(gameStoreState)),
    {
      getState: () => gameStoreState,
      setState: (partial: Record<string, unknown>) => Object.assign(gameStoreState, partial),
      subscribe: vi.fn<(listener: (state: typeof gameStoreState) => void) => () => void>(
        () => () => {},
      ),
    },
  );
  const multiplayerState = {
    displayName: "Player",
    setActionPending: vi.fn(),
    setActivePlayerId: vi.fn(),
    setConnectionStatus: vi.fn(),
    setIsSpectator: vi.fn(),
    setLatency: vi.fn(),
    setOpponentDisplayName: vi.fn(),
    setSpectators: vi.fn(),
    setStateWithheld: vi.fn(),
    showToast: vi.fn(),
  };
  return {
    adapters,
    adoptLoadedReturnMode: vi.fn(),
    wsListeners,
    acknowledgeFullTerminalDelivery: vi.fn(async () => true),
    bootstrapFullTerminalDelivery: vi.fn(async (): Promise<FullTerminalDelivery | null> => null),
    clearWsSession: vi.fn(),
    commitFullTerminalDelivery: vi.fn(async () => true),
    detectServerUrl: vi.fn(async () => "ws://test-server"),
    gameStoreState,
    loadWsSession: vi.fn<() => Record<string, unknown> | null>(() => null),
    loadFullTerminalDelivery: vi.fn(async (): Promise<FullTerminalDelivery | null> => null),
    multiplayerState,
    readFullTerminalResult: vi.fn(async (): Promise<FullTerminalDelivery | null> => null),
    replaceFullTerminalDelivery: vi.fn(async (_recipient: FullTerminalRecipient, _delivery: FullTerminalDelivery) => true),
    tryReconnect,
    useGameStore,
    WebSocketAdapter,
  };
});

vi.mock("../../adapter/ws-adapter", () => ({
  NativeEngineVersionMismatchError: class extends Error {},
  WebSocketAdapter,
  // Without these the reconnect case throws inside the terminal-delivery
  // probe and returns before any socket is opened.
  bootstrapFullTerminalDelivery,
  readFullTerminalResult,
  acknowledgeFullTerminalDelivery,
}));

vi.mock("../../services/fullTerminalResult", () => ({
  loadFullTerminalDelivery,
  commitFullTerminalDelivery,
  replaceFullTerminalDelivery,
}));

vi.mock("../../adapter/wasm-adapter", () => ({
  WasmAdapter: class {
    cardDbLoaded = true;
    initialize = vi.fn(async () => {});
    resetGameState = vi.fn();
  },
  getSharedAdapter: vi.fn(),
}));

vi.mock("../../services/nativeEngine", () => ({
  canAttemptNativeEngine: () => false,
  ensureNativeEngine: vi.fn(),
  nativeEngineKeyForCurrentOrigin: () => null,
}));

vi.mock("../../services/nativeEngineSocket", () => ({ NativeEngineSocket: class {} }));

vi.mock("../../stores/gameStore", () => ({
  clearActiveGame: vi.fn(),
  clearGame: vi.fn(),
  clearP2PHostSession: vi.fn(),
  loadActiveGame: vi.fn(() => null),
  loadGame: vi.fn(async () => null),
  loadP2PHostSession: vi.fn(),
  seatSource: () => "seat-zero",
  nextGameSessionGeneration: vi.fn(() => 1),
  saveActiveGame: vi.fn(),
  useGameStore,
}));

vi.mock("../../constants/storage", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../constants/storage")>(),
  ACTIVE_DECK_KEY: "active-deck",
  isRandomDeckSelection: () => false,
  loadActiveDeck: () => ({ main: [{ count: 1, name: "Island", sourcePrinting: { setCode: "aaa", collectorNumber: "001" } }], sideboard: [] }),
  loadSavedDeckBracket: () => null,
}));

// Partially mocked: `deckCatalog` reads real registry tables at module scope.
vi.mock("../../data/formatRegistry", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../data/formatRegistry")>()),
  formatSuppliesDeck: () => false,
}));

vi.mock("../../services/aiDeckCatalog", () => ({
  buildLegalAiDeckCatalog: vi.fn(async () => ({ candidates: [] })),
}));

vi.mock("../../services/randomDeckSelection", () => ({
  pickRandomDeckCandidate: (candidates: unknown[]) => candidates[0],
}));

vi.mock("../../stores/preferencesStore", () => ({
  AI_DECK_RANDOM: "Random",
  usePreferencesStore: Object.assign(vi.fn(), {
    getState: () => ({
      aiSeats: [], cedhMode: false, nativeEngineEnabled: false, artChain: [], artOverrides: {},
      priorityPassingMode: "Standard",
    }),
  }),
}));

vi.mock("../../stores/loadedReturnMode", () => ({
  adoptLoadedReturnMode,
  priorityModeAtLoadStart: () => ({ mode: "Standard", picks: 0 }),
}));

vi.mock("../../services/cedhLock", () => ({
  effectiveAiDifficulty: (difficulty: string) => difficulty,
}));

vi.mock("../../game/controllers/gameLoopController", () => ({
  createGameLoopController: vi.fn(() => ({ start: vi.fn(), dispose: vi.fn(), stop: vi.fn() })),
}));

vi.mock("../../game/dispatch", () => ({
  dispatchAction: vi.fn(),
  processRemoteUpdate: vi.fn(async () => {}),
}));

vi.mock("../../game/sessionCleanup", () => ({ clearPromptOverlayState: vi.fn() }));

vi.mock("../../hooks/useGameplayPreferencesSync", () => ({
  useGameplayPreferencesSync: vi.fn(),
}));

vi.mock("../../audio/AudioManager", () => ({ audioManager: { setContext: vi.fn() } }));

vi.mock("../../stores/multiplayerStore", () => ({
  useMultiplayerStore: Object.assign(vi.fn(), {
    getState: () => multiplayerState,
    setState: vi.fn(),
  }),
}));

vi.mock("../../stores/multiplayerDraftStore", () => ({
  useMultiplayerDraftStore: { getState: () => ({ matchPairing: null }) },
}));

vi.mock("../../services/playerAvatars", () => ({
  assignRandomAvatars: vi.fn(() => []),
  avatarCardNameForName: vi.fn(),
  fetchAvatarArtUrl: vi.fn(async () => null),
}));

vi.mock("../../services/multiplayerSession", () => ({
  clearWsSession,
  loadWsSession,
  saveWsSession: vi.fn(),
}));

vi.mock("../../pwa/updateMarker", () => ({ consumeRecentAutoUpdateMarker: vi.fn() }));

vi.mock("../../services/quickDraftPersistence", () => ({ loadDraftRun: vi.fn() }));

vi.mock("../../services/serverDetection", () => ({ detectServerUrl }));

import { GameProvider, type GameProviderProps } from "../GameProvider";

function renderJoin(props: Pick<GameProviderProps, "serverUrl" | "joinCode" | "launchDeck">) {
  return render(
    <GameProvider gameId="g1" mode="online" {...props}>
      <div />
    </GameProvider>,
  );
}

async function openedServerUrl(): Promise<string> {
  await waitFor(() => {
    expect(adapters).toHaveLength(1);
  });
  return adapters[0].serverUrl;
}

describe("GameProvider join origin", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    adapters.splice(0);
    loadWsSession.mockReturnValue(null);
    loadFullTerminalDelivery.mockResolvedValue(null);
    bootstrapFullTerminalDelivery.mockResolvedValue(null);
    readFullTerminalResult.mockResolvedValue(null);
    replaceFullTerminalDelivery.mockResolvedValue(true);
    detectServerUrl.mockResolvedValue("ws://test-server");
    gameStoreState.adapter = null;
    gameStoreState.gameId = null;
  });

  afterEach(() => {
    cleanup();
    vi.unstubAllEnvs();
  });

  it("opens the join socket on the route's origin", async () => {
    renderJoin({ joinCode: "ABC123", serverUrl: "wss://origin.example/ws" });

    await expect(openedServerUrl()).resolves.toBe("wss://origin.example/ws");
    expect(detectServerUrl).not.toHaveBeenCalled();
  });

  it("keeps the VITE_WS_URL override ahead of the route's origin", async () => {
    vi.stubEnv("VITE_WS_URL", "ws://forced");

    renderJoin({ joinCode: "ABC123", serverUrl: "wss://origin.example/ws" });

    await expect(openedServerUrl()).resolves.toBe("ws://forced");
  });

  it("falls back to the hosting server when the route carried no origin", async () => {
    renderJoin({ joinCode: "ABC123" });

    await expect(openedServerUrl()).resolves.toBe("ws://test-server");
  });

  it("submits the confirmed deck and sleeve after async server detection", async () => {
    let release!: (url: string) => void;
    detectServerUrl.mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
    renderJoin({
      joinCode: "ABC123",
      launchDeck: {
        name: "Confirmed",
        parsedDeck: { main: [{ count: 2, name: "Forest" }], sideboard: [] },
        bracket: null,
        combo: { kind: "undeclared" },
        presentation: { sleeve: { type: "Pattern", pattern: "Slash", color: "#763137" } },
      },
    });
    await waitFor(() => expect(detectServerUrl).toHaveBeenCalledOnce());
    expect(adapters).toHaveLength(0);
    release("ws://detected.example");
    await expect(openedServerUrl()).resolves.toBe("ws://detected.example");
    // The active-deck mock would give the provider an Island with the default back.
    expect(adapters[0].deck).toMatchObject({
      main_deck: ["Forest", "Forest"],
      sleeve: { type: "Pattern", pattern: "Slash", color: "#763137" },
    });
  });

  it("reconnects on the server the session was recorded on", async () => {
    loadWsSession.mockReturnValue({
      gameCode: "ABC123",
      playerToken: "tok",
      fullKey: { game_code: "ABC123", generation: 1 },
      serverUrl: "wss://session.example/ws",
      timestamp: Date.now(),
    });

    // No `joinCode` -> the reconnect branch. It reaches the socket-open site
    // only because both terminal-delivery probes resolve `null`.
    renderJoin({ serverUrl: "wss://origin.example/ws" });

    await expect(openedServerUrl()).resolves.toBe("wss://session.example/ws");
    await waitFor(() => {
      expect(tryReconnect).toHaveBeenCalled();
    });
    // A sourced active deck would reach the shared metadata adapter on a fresh join.
    expect(getSharedAdapter).not.toHaveBeenCalled();
  });

  it("reads a rejoined game's return mode from the first board of a reload only", async () => {
    loadWsSession.mockReturnValue({
      gameCode: "ABC123",
      playerToken: "tok",
      fullKey: { game_code: "ABC123", generation: 1 },
      serverUrl: "wss://session.example/ws",
      timestamp: Date.now(),
    });
    wsListeners.length = 0;
    renderJoin({ serverUrl: "wss://origin.example/ws" });
    await waitFor(() => expect(tryReconnect).toHaveBeenCalled());

    const board = gameStateFactory.build({ turn_number: 3 });
    const deliver = () => wsListeners.forEach((listener) => listener({
      type: "stateChanged",
      snapshot: { state: board, legalResult: { actions: [], autoPassRecommended: false }, seq: 1 },
      events: [],
    }));
    deliver();
    deliver();

    expect(adoptLoadedReturnMode).toHaveBeenCalledExactlyOnceWith(board, 0, { mode: "Standard", picks: 0 });
  });

  it("opens no socket for an online route with neither a join code nor a saved session", async () => {
    const onWsEvent = vi.fn();

    render(
      <GameProvider gameId="g1" mode="online" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(onWsEvent).toHaveBeenCalledWith({ type: "reconnectFailed" });
    });
    expect(adapters).toHaveLength(0);
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(multiplayerState.setConnectionStatus).toHaveBeenLastCalledWith("disconnected");
  });

  it("does not open a socket when a terminal delivery is waiting", async () => {
    loadWsSession.mockReturnValue({
      gameCode: "ABC123",
      playerToken: "tok",
      fullKey: { game_code: "ABC123", generation: 1 },
      serverUrl: "wss://session.example/ws",
      timestamp: Date.now(),
    });
    const finalView = gameStateFactory.build({ turn_number: 7 });
    bootstrapFullTerminalDelivery.mockResolvedValue({
      key: { game_code: "ABC123", generation: 1 },
      terminalRevision: 8,
      deliveryId: "d1",
      credential: "c1",
      display: { winner: 1, reason: "Match conceded" },
      finalView,
    });
    const onWsEvent = vi.fn();

    render(
      <GameProvider gameId="g1" mode="online" serverUrl="wss://origin.example/ws" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    // Negative control for the recipe above: the reconnect case's reach
    // depends on the `null` terminal path, not on the mock merely existing.
    await waitFor(() => {
      expect(onWsEvent).toHaveBeenCalledWith(
        expect.objectContaining({ type: "terminalDelivery" }),
      );
    });
    expect(commitFullTerminalDelivery).toHaveBeenCalledWith(
      { endpoint: "wss://session.example/ws", playerToken: "tok" },
      expect.objectContaining({ finalView }),
    );
    expect(acknowledgeFullTerminalDelivery).toHaveBeenCalledOnce();
    expect(commitFullTerminalDelivery.mock.invocationCallOrder[0])
      .toBeLessThan(acknowledgeFullTerminalDelivery.mock.invocationCallOrder[0]);
    expect(adapters).toHaveLength(0);
  });

  it("emits the locally retained final view after an acknowledged terminal refresh", async () => {
    const localFinalView = gameStateFactory.build({ turn_number: 7 });
    const localDelivery: FullTerminalDelivery = {
      key: { game_code: "ABC123", generation: 1 },
      terminalRevision: 8,
      deliveryId: "d1",
      credential: "c1",
      display: { winner: 1, reason: "Match conceded" },
      finalView: localFinalView,
    };
    const refreshed: FullTerminalDelivery = {
      ...localDelivery,
      terminalRevision: 9,
      display: { winner: 1, reason: "Match conceded" },
    };
    delete refreshed.finalView;
    let locallyStored: { terminalRevision: number; finalView?: unknown } = localDelivery;

    loadWsSession.mockReturnValue({
      gameCode: "ABC123",
      playerToken: "tok",
      fullKey: localDelivery.key,
      serverUrl: "wss://session.example/ws",
      timestamp: Date.now(),
    });
    loadFullTerminalDelivery.mockResolvedValue(localDelivery);
    readFullTerminalResult.mockResolvedValue(refreshed);
    replaceFullTerminalDelivery.mockImplementation(async (_recipient, replacement) => {
      // Model the real persistence helper: a matching terminal authority keeps
      // its already durable view when an acknowledged server read omits it.
      locallyStored = replacement.finalView === undefined
        ? { ...replacement, finalView: localFinalView }
        : replacement;
      return true;
    });
    const onWsEvent = vi.fn();

    render(
      <GameProvider gameId="g1" mode="online" serverUrl="wss://origin.example/ws" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(onWsEvent).toHaveBeenCalledWith(expect.objectContaining({
        type: "terminalDelivery",
        delivery: expect.objectContaining({
          terminalRevision: 9,
          finalView: localFinalView,
        }),
      }));
    });
    expect(locallyStored.finalView).toEqual(localFinalView);
    expect(locallyStored.terminalRevision).toBe(9);
    expect(replaceFullTerminalDelivery).toHaveBeenCalledWith(
      { endpoint: "wss://session.example/ws", playerToken: "tok" },
      expect.objectContaining({ deliveryId: "d1", credential: "c1" }),
    );
    expect(acknowledgeFullTerminalDelivery).toHaveBeenCalledWith(
      "wss://session.example/ws",
      "d1",
      "c1",
      // A browser route has no socket factory; native routes supply one.
      undefined,
    );
    expect(replaceFullTerminalDelivery.mock.invocationCallOrder[0])
      .toBeLessThan(acknowledgeFullTerminalDelivery.mock.invocationCallOrder[0]);
    expect(adapters).toHaveLength(0);
  });

  it.each([
    ["FullSessionKey", { key: { game_code: "XYZ789", generation: 2 } }],
    ["deliveryId", { deliveryId: "d2" }],
    ["credential", { credential: "c2" }],
  ])("keeps the retained result and route when a refreshed read's %s differs", async (_field, changedTuple) => {
    const localDelivery: FullTerminalDelivery = {
      key: { game_code: "ABC123", generation: 1 },
      terminalRevision: 8,
      deliveryId: "d1",
      credential: "c1",
      display: { winner: 1, reason: "Match conceded" },
      finalView: gameStateFactory.build({ turn_number: 7 }),
    };
    const refreshed: FullTerminalDelivery = {
      ...localDelivery,
      ...changedTuple,
      terminalRevision: 9,
      display: { winner: 0, reason: "Another game's result" },
      finalView: undefined,
    };
    loadWsSession.mockReturnValue({
      gameCode: "ABC123",
      playerToken: "tok",
      fullKey: localDelivery.key,
      serverUrl: "wss://session.example/ws",
      timestamp: Date.now(),
    });
    loadFullTerminalDelivery.mockResolvedValue(localDelivery);
    readFullTerminalResult.mockResolvedValue(refreshed);
    const onWsEvent = vi.fn();

    render(
      <GameProvider gameId="g1" mode="online" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(onWsEvent).toHaveBeenCalledWith({
        type: "terminalUnavailable",
        message: "Mismatched terminal delivery read",
      });
    });
    // Reach guard: the read ran against the retained credential.
    expect(readFullTerminalResult).toHaveBeenCalledWith("wss://session.example/ws", "c1", undefined);
    // Only the retained summary was published; the foreign reply was never
    // retained, displayed, or acknowledged, and the route was not released.
    const published = onWsEvent.mock.calls
      .map(([event]) => event as { type: string; delivery?: FullTerminalDelivery })
      .filter((event) => event.type === "terminalDelivery");
    expect(published).toEqual([
      { type: "terminalDelivery", delivery: { ...localDelivery, finalView: undefined } },
    ]);
    expect(replaceFullTerminalDelivery).not.toHaveBeenCalled();
    expect(acknowledgeFullTerminalDelivery).not.toHaveBeenCalled();
    expect(clearWsSession).not.toHaveBeenCalled();
    expect(adapters).toHaveLength(0);
  });

  it("reports a misrouted bootstrap reply without committing, acknowledging, or reconnecting", async () => {
    loadWsSession.mockReturnValue({
      gameCode: "ABC123",
      playerToken: "tok",
      fullKey: { game_code: "ABC123", generation: 1 },
      serverUrl: "wss://session.example/ws",
      timestamp: Date.now(),
    });
    // The request helper binds the reply to the requested key and throws on a
    // foreign one (see the ws-adapter terminal helper tests).
    bootstrapFullTerminalDelivery.mockRejectedValue(new Error("Mismatched terminal bootstrap key"));
    const onWsEvent = vi.fn();

    render(
      <GameProvider gameId="g1" mode="online" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(onWsEvent).toHaveBeenCalledWith({
        type: "terminalUnavailable",
        message: "Mismatched terminal bootstrap key",
      });
    });
    expect(commitFullTerminalDelivery).not.toHaveBeenCalled();
    expect(acknowledgeFullTerminalDelivery).not.toHaveBeenCalled();
    expect(clearWsSession).not.toHaveBeenCalled();
    expect(adapters).toHaveLength(0);
  });
});
