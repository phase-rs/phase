import { cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PROTOCOL_VERSION } from "../../adapter/ws-adapter";
import { SPECTATOR_PLAYER_ID } from "../../constants/game";
import { gameStateFactory } from "../../test/factories/gameStateFactory";
import { loadWsSession, WS_SESSION_STORAGE_KEY, type WsSessionData } from "../../services/multiplayerSession";
import { recoverFullTerminal } from "../../services/fullTerminalRecovery";

/**
 * Watching a game from the lobby: the route's `code` has to reach the server in
 * `SpectatorJoin`, and the server's answer has to become the first board. The
 * adapter is the real one; only the socket is a stand-in.
 */
const { boards, multiplayerState, saveWsSession, clearWsSession, useGameStore } = vi.hoisted(() => {
  const boards: unknown[] = [];
  const gameStoreState = {
    adapter: null as unknown,
    gameId: null as string | null,
    gameState: null,
    // What the store does with a fresh adapter, up to its first board.
    initGame: vi.fn(async (_gameId: string, adapter: {
      initialize(): Promise<void>;
      initializeGame(): Promise<unknown>;
      getState(): Promise<unknown>;
    }) => {
      await adapter.initialize();
      await adapter.initializeGame();
      boards.push(await adapter.getState());
    }),
    reset: vi.fn(),
    setEngineMode: vi.fn(),
    setGameMode: vi.fn(),
  };
  const useGameStore = Object.assign(
    vi.fn((selector: (state: typeof gameStoreState) => unknown) => selector(gameStoreState)),
    {
      getState: () => gameStoreState,
      setState: (partial: Record<string, unknown>) => Object.assign(gameStoreState, partial),
      subscribe: vi.fn(() => () => {}),
    },
  );
  const multiplayerState = {
    displayName: "Watcher",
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
    boards,
    multiplayerState,
    saveWsSession: vi.fn(),
    clearWsSession: vi.fn(),
    useGameStore,
  };
});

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

vi.mock("../../stores/multiplayerStore", () => ({
  useMultiplayerStore: Object.assign(vi.fn(), {
    getState: () => multiplayerState,
    setState: vi.fn(),
    subscribe: () => vi.fn(),
  }),
}));

vi.mock("../../stores/multiplayerDraftStore", () => ({
  useMultiplayerDraftStore: { getState: () => ({ matchPairing: null }) },
}));

vi.mock("../../services/multiplayerSession", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/multiplayerSession")>();
  return { ...actual, clearWsSession, loadWsSession: vi.fn(actual.loadWsSession), saveWsSession };
});

vi.mock("../../services/fullTerminalRecovery", () => ({
  recoverFullTerminal: vi.fn(async () => "continue"),
}));

vi.mock("../../services/nativeEngine", () => ({
  canAttemptNativeEngine: () => false,
  ensureNativeEngine: vi.fn(),
  nativeEngineKeyForCurrentOrigin: () => null,
}));


vi.mock("../../stores/preferencesStore", () => ({
  AI_DECK_RANDOM: "Random",
  usePreferencesStore: Object.assign(vi.fn(), {
    subscribe: vi.fn(() => () => {}),
    getState: () => ({
      aiSeats: [], cedhMode: false, nativeEngineEnabled: false, artChain: [], artOverrides: {},
      priorityPassingMode: "Standard",
    }),
  }),
}));

vi.mock("../../hooks/useGameplayPreferencesSync", () => ({ useGameplayPreferencesSync: vi.fn() }));
vi.mock("../../game/dispatch", () => ({ dispatchAction: vi.fn(), processRemoteUpdate: vi.fn(async () => {}) }));
vi.mock("../../game/sessionCleanup", () => ({ clearPromptOverlayState: vi.fn() }));
vi.mock("../../adapter/wasm-adapter", () => ({
  WasmAdapter: class {},
  getSharedAdapter: () => ({ openStateCodecSession: async () => null }),
}));
vi.mock("../../audio/AudioManager", () => ({ audioManager: { setContext: vi.fn() } }));
vi.mock("../../pwa/updateMarker", () => ({ consumeRecentAutoUpdateMarker: vi.fn() }));
vi.mock("../../services/playerAvatars", () => ({
  assignRandomAvatars: vi.fn(() => []),
  avatarCardNameForName: vi.fn(),
  fetchAvatarArtUrl: vi.fn(async () => null),
}));

import { processRemoteUpdate } from "../../game/dispatch";
import { clearActiveGame } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { GameProvider } from "../GameProvider";

class FakeSocket extends EventTarget {
  static OPEN = 1;
  static CLOSED = 3;
  static last: FakeSocket | null = null;
  readyState = FakeSocket.OPEN;
  binaryType: BinaryType = "blob";
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  send = vi.fn<(frame: string) => void>();
  close = vi.fn();
  constructor(public url: string) {
    super();
    FakeSocket.last = this;
  }
  receive(frame: unknown) {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }
  sent(): { type: string; data?: Record<string, unknown> }[] {
    return this.send.mock.calls.map(([frame]) => JSON.parse(frame));
  }
}

function storePlayerSession() {
  const session = {
    gameCode: "OWN001",
    playerId: 0,
    playerToken: "own-seat-token",
    fullKey: { game_code: "OWN001", generation: 1 },
    serverUrl: "ws://player.example/ws",
    timestamp: Date.now(),
  } satisfies WsSessionData;
  const raw = JSON.stringify(session);
  localStorage.setItem(WS_SESSION_STORAGE_KEY, raw);
  return raw;
}

describe("GameProvider watching a game", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    boards.splice(0);
    FakeSocket.last = null;
    vi.stubGlobal("WebSocket", FakeSocket);
  });

  afterEach(() => {
    cleanup();
    localStorage.removeItem(WS_SESSION_STORAGE_KEY);
    vi.unstubAllGlobals();
  });

  it.each([false, true])("fails a code-less watch link with saved session %s", async (hasSession) => {
    const saved = hasSession ? storePlayerSession() : null;
    const onWsEvent = vi.fn();
    const onWatchFailed = vi.fn();
    render(
      <GameProvider gameId="g1" mode="spectate" serverUrl="ws://origin.example/ws" onWsEvent={onWsEvent} onWatchFailed={onWatchFailed}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => expect(onWatchFailed).toHaveBeenCalledOnce());
    expect(onWsEvent).not.toHaveBeenCalled();
    expect(multiplayerState.setConnectionStatus).toHaveBeenLastCalledWith("disconnected");
    expect(multiplayerState.showToast).toHaveBeenCalledExactlyOnceWith("Connection failed. Retry or change server in Settings.");
    expect(FakeSocket.last).toBeNull();
    expect(recoverFullTerminal).not.toHaveBeenCalled();
    expect(loadWsSession).not.toHaveBeenCalled();
    expect(clearWsSession).not.toHaveBeenCalled();
    expect(localStorage.getItem(WS_SESSION_STORAGE_KEY)).toBe(saved);
  });

  it("sends the watch code without using a saved player session", async () => {
    const saved = storePlayerSession();
    render(
      <GameProvider gameId="g1" mode="spectate" joinCode="GAME01" serverUrl="ws://origin.example/ws">
        <div />
      </GameProvider>,
    );

    await waitFor(() => expect(FakeSocket.last?.onmessage).toBeTruthy());
    const socket = FakeSocket.last!;
    socket.receive({
      type: "ServerHello",
      data: { server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full" },
    });
    await waitFor(() => expect(socket.sent()).toContainEqual({ type: "SpectatorJoin", data: { game_code: "GAME01" } }));
    expect(loadWsSession).not.toHaveBeenCalled();
    expect(recoverFullTerminal).not.toHaveBeenCalled();
    expect(saveWsSession).not.toHaveBeenCalled();
    expect(clearWsSession).not.toHaveBeenCalled();
    expect(localStorage.getItem(WS_SESSION_STORAGE_KEY)).toBe(saved);
  });

  it("clears the previous roster before watching and shows the watched roster and board", async () => {
    render(
      <GameProvider gameId="g1" mode="spectate" joinCode="GAME01" serverUrl="ws://origin.example/ws">
        <div />
      </GameProvider>,
    );

    await waitFor(() => expect(FakeSocket.last?.onmessage).toBeTruthy());
    const socket = FakeSocket.last!;
    socket.receive({
      type: "ServerHello",
      data: { server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full" },
    });
    await waitFor(() => expect(socket.sent().map((frame) => frame.type)).toContain("SpectatorJoin"));
    expect(socket.sent().find((frame) => frame.type === "SpectatorJoin")?.data).toEqual({ game_code: "GAME01" });
    expect(useMultiplayerStore.setState).toHaveBeenCalledWith({
      playerNames: new Map(),
      opponentDisplayName: null,
    });

    // The server's answer to a watcher: no seat, no token, the game's own key.
    socket.receive({
      type: "GameStarted",
      data: {
        state_revision: 4,
        state: gameStateFactory.build({ turn_number: 3 }),
        your_player: SPECTATOR_PLAYER_ID,
        player_names: ["Ada", "Grace"],
        legal_actions: [],
        full_key: { game_code: "GAME01", generation: 1 },
      },
    });

    await waitFor(() => expect(boards).toHaveLength(1));
    expect(boards[0]).toMatchObject({ turn_number: 3 });
    await waitFor(() => expect(multiplayerState.setConnectionStatus).toHaveBeenCalledWith("connected"));
    expect(multiplayerState.setActivePlayerId).toHaveBeenCalledWith(SPECTATOR_PLAYER_ID);
    expect(multiplayerState.setIsSpectator).toHaveBeenCalledWith(true);
    expect(useMultiplayerStore.setState).toHaveBeenLastCalledWith({
      playerNames: new Map([[0, "Ada"], [1, "Grace"]]),
    });
    expect(multiplayerState.showToast).not.toHaveBeenCalled();
    // A watcher holds no seat, so there is no session to resume or to forget.
    expect(saveWsSession).not.toHaveBeenCalled();
    expect(clearWsSession).not.toHaveBeenCalled();
  });

  // The active game is what the menu's Resume button opens. The game a watcher sees end is
  // someone else's; a player's own ended game has nothing left to resume.
  it.each([
    { who: "a watcher", mode: "spectate", join: "SpectatorJoin", seat: SPECTATOR_PLAYER_ID, cleared: 0 },
    { who: "a player", mode: "online", join: "JoinGameWithPassword", seat: 1, cleared: 1 },
  ] as const)("for $who, the game's end clears the active game $cleared times", async ({ mode, join, seat, cleared }) => {
    render(
      <GameProvider gameId="g1" mode={mode} joinCode="GAME01" serverUrl="ws://origin.example/ws">
        <div />
      </GameProvider>,
    );
    await waitFor(() => expect(FakeSocket.last?.onmessage).toBeTruthy());
    const socket = FakeSocket.last!;
    socket.receive({
      type: "ServerHello",
      data: { server_version: "0.0.0-test", build_commit: "testhash", protocol_version: PROTOCOL_VERSION, mode: "Full" },
    });
    await waitFor(() => expect(socket.sent().map((frame) => frame.type)).toContain(join));
    const key = { game_code: "GAME01", generation: 1 };
    socket.receive({
      type: "GameStarted",
      data: {
        state_revision: 4,
        state: gameStateFactory.build({ turn_number: 3 }),
        your_player: seat,
        ...(mode === "online" ? { player_token: "seat-token" } : {}),
        player_names: ["Ada", "Grace"],
        legal_actions: [],
        full_key: key,
      },
    });
    await waitFor(() => expect(boards).toHaveLength(1));
    vi.mocked(clearActiveGame).mockClear();

    socket.receive({
      type: "StateUpdate",
      data: { state_revision: 5, state: gameStateFactory.gameOver(0).build(), events: [], legal_actions: [], full_key: key },
    });

    // The ending did arrive, for both.
    await waitFor(() => expect(processRemoteUpdate).toHaveBeenCalledTimes(1));
    expect(vi.mocked(processRemoteUpdate).mock.calls[0][0]).toMatchObject({ state: { waiting_for: { type: "GameOver" } } });
    expect(clearActiveGame).toHaveBeenCalledTimes(cleared);
  });
});
