/**
 * Two server rooms, one after the other in one tab: the real page, GameProvider
 * and WebSocketAdapter. The server is simulated; the board, the local engine,
 * card data and sound are left out.
 */
import "fake-indexeddb/auto";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { type NavigateFunction, MemoryRouter, Route, Routes, useNavigate } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { GamePage } from "../GamePage.tsx";
import { PROTOCOL_VERSION } from "../../adapter/ws-adapter.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName, playerToastKey, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";

vi.mock("../../game/controllers/gameLoopController.ts", () => ({
  createGameLoopController: () => ({ start: vi.fn(), stop: vi.fn(), dispose: vi.fn() }),
}));
vi.mock("../../adapter/wasm-adapter.ts", () => ({
  WasmAdapter: class {},
  getSharedAdapter: () => ({ openStateCodecSession: async () => null }),
}));
vi.mock("../../services/nativeEngine.ts", async (original) => ({
  ...(await original<typeof import("../../services/nativeEngine.ts")>()),
  canAttemptNativeEngine: () => false,
  nativeEngineKeyForCurrentOrigin: () => null,
}));
vi.mock("../../constants/storage.ts", async (original) => ({
  ...(await original<typeof import("../../constants/storage.ts")>()),
  loadActiveDeck: () => ({ main: [{ name: "Island", count: 60 }], sideboard: [] }),
}));
vi.mock("../../hooks/useGameplayPreferencesSync.ts", () => ({ useGameplayPreferencesSync: vi.fn() }));
vi.mock("../../audio/AudioManager.ts", async (original) => {
  const actual = await original<typeof import("../../audio/AudioManager.ts")>();
  return { ...actual, audioManager: Object.assign(actual.audioManager, { setContext: vi.fn() }) };
});
vi.mock("../../audio/useAudioContext.ts", () => ({ useAudioContext: vi.fn() }));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: null, isLoading: false }),
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
}));
vi.mock("../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null, useLocalizedCardName: (name: string) => name,
  useCardParseDetails: () => null, useCardRulings: () => [],
}));
vi.mock("../../components/board/BattlefieldBackground.tsx", () => ({ BattlefieldBackground: () => null }));
vi.mock("../../components/board/GameBoard.tsx", () => ({ GameBoard: () => null }));

interface Frame { type: string; data?: { game_code?: string } }

class ServerSocket extends EventTarget {
  static OPEN = 1;
  static joined = new Map<string, ServerSocket>();
  /** Sockets on which the page came back to a game it was in. */
  static returned: ServerSocket[] = [];
  readyState = 1;
  binaryType: BinaryType = "blob";
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  constructor(readonly url: string) {
    super();
    queueMicrotask(() => this.receive("ServerHello", {
      server_version: "test", build_commit: "test", protocol_version: PROTOCOL_VERSION, mode: "Full",
    }));
  }
  receive(type: string, data: unknown) {
    this.onmessage?.({ data: JSON.stringify({ type, data }) });
  }
  send(raw: string) {
    if (typeof raw !== "string") return;
    const { type, data } = JSON.parse(raw) as Frame;
    if (type === "JoinGameWithPassword") ServerSocket.joined.set(data!.game_code!, this);
    if (type === "Reconnect") ServerSocket.returned.push(this);
    // No finished result is waiting for this player.
    if (type === "BootstrapTerminalDelivery") queueMicrotask(() => this.receive("TerminalBootstrapResult", {}));
    // The page saves the game as it starts.
    if (type === "ExportAuthoritativeState") {
      queueMicrotask(() => this.receive("AuthoritativeStateExport", { state: JSON.stringify(board) }));
    }
  }
  close() {
    if (this.readyState === 3) return;
    this.readyState = 3;
    queueMicrotask(() => { this.onclose?.(); this.dispatchEvent(new Event("close")); });
  }
}

const board = gameStateFactory.withPlayers(0, 1, 2).priority(0).build();
const fullKey = (code: string) => ({ game_code: code, generation: 1 });
const started = (code: string, names: string[]) => ({
  state_revision: 1, state: board, your_player: 0, player_token: `${code}-token`,
  full_key: fullKey(code), player_names: names, opponent_name: names[2],
});
const away = (code: string) => ({ full_key: fullKey(code), seats: [{ player: 2, grace_seconds: 60 }] });
const route = (id: string, code: string) =>
  `/game/${id}?mode=join&code=${code}&players=3&server=${encodeURIComponent("wss://rooms.example/ws")}`;

let navigate: NavigateFunction;
function CaptureNavigate() {
  navigate = useNavigate();
  return null;
}

async function room(code: string): Promise<ServerSocket> {
  await waitFor(() => expect(ServerSocket.joined.has(code)).toBe(true));
  return ServerSocket.joined.get(code)!;
}

const open = (path: string) => render(
  <MemoryRouter initialEntries={[path]}>
    <CaptureNavigate />
    <Routes>
      <Route path="/game/:id" element={<GamePage />} />
      <Route path="*" element={null} />
    </Routes>
  </MemoryRouter>,
);

const label = () => useMultiplayerStore.getState().toasts.get(playerToastKey(2))?.message;
const game = useGameStore.getState();
const multiplayer = useMultiplayerStore.getState();
const preferences = usePreferencesStore.getState();

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  ServerSocket.joined.clear();
  ServerSocket.returned = [];
  vi.stubGlobal("WebSocket", ServerSocket);
  usePreferencesStore.setState({ animationSpeedMultiplier: 0, multiplayerSplitLayoutNudgeDismissed: true });
});

afterEach(async () => {
  cleanup();
  await act(async () => { for (const socket of [...ServerSocket.joined.values(), ...ServerSocket.returned]) socket.close(); });
  vi.unstubAllGlobals();
  act(() => {
    useGameStore.setState(game, true);
    useMultiplayerStore.setState(multiplayer, true);
    usePreferencesStore.setState(preferences, true);
  });
});

it("never names a player of the last room in the next one's waiting room, and names Ana once the roster arrives", async () => {
  open(route("first", "ROOM01"));
  const first = await room("ROOM01");
  await act(async () => {
    first.receive("GameStarted", started("ROOM01", ["Me", "Abe", "Ben"]));
    first.receive("AwaitedSeats", away("ROOM01"));
  });
  await waitFor(() => expect(label()).toBe("Ben disconnected"));
  expect(useMultiplayerStore.getState().opponentDisplayName).toBe("Ben");

  await act(async () => { await navigate("/"); });
  expect(label()).toBeUndefined();

  const labels = new Set<string>();
  const stop = useMultiplayerStore.subscribe(() => { const now = label(); if (now) labels.add(now); });
  try {
    await act(async () => { await navigate(route("second", "ROOM02")); });
    const second = await room("ROOM02");
    // The room still waits to fill: a seat, a first state and the list, but no names yet.
    await act(async () => {
      second.receive("SessionAttached", {
        game_code: "ROOM02", player_id: 0, player_token: "ROOM02-token", full_key: fullKey("ROOM02"),
      });
      second.receive("StateUpdate", { state_revision: 0, state: board, events: [], full_key: fullKey("ROOM02") });
      second.receive("AwaitedSeats", away("ROOM02"));
    });
    expect(label()).toBe("Opp 3 disconnected");
    // The plate of the only opponent reads this one.
    expect(useMultiplayerStore.getState().opponentDisplayName).toBeNull();

    await act(async () => {
      second.receive("GameStarted", started("ROOM02", ["Me", "Cid", "Ana"]));
      second.receive("AwaitedSeats", away("ROOM02"));
    });
    await waitFor(() => expect(label()).toBe("Ana disconnected"));
    expect([...labels]).toEqual(["Opp 3 disconnected", "Ana disconnected"]);
  } finally {
    stop();
  }
});

it("keeps the players' names on a board through a dropped connection and a resume on a fresh page", async () => {
  const names = ["Me", "Abe", "Ben"];
  const page = open(route("first", "ROOM01"));
  const first = await room("ROOM01");

  // The name seat 2 has at every step while a board is up, for whatever draws it.
  const shown = new Set<string>();
  const look = () => { if (useGameStore.getState().gameState) shown.add(getPlayerDisplayName(2)); };
  const stops = [useGameStore.subscribe(look), useMultiplayerStore.subscribe(look)];
  try {
    await act(async () => first.receive("GameStarted", started("ROOM01", names)));
    await waitFor(() => expect(useGameStore.getState().gameState).not.toBeNull());

    await act(async () => first.close());
    await waitFor(() => expect(ServerSocket.returned).toHaveLength(1), { timeout: 10_000 });
    expect(useGameStore.getState().gameState).not.toBeNull();
    expect(useMultiplayerStore.getState().connectionStatus).toBe("connecting");
    await act(async () => ServerSocket.returned[0].receive("GameStarted", { ...started("ROOM01", names), state_revision: 2 }));
    await waitFor(() => expect(useMultiplayerStore.getState().connectionStatus).toBe("connected"));

    page.unmount();
    // A new page starts with empty stores.
    act(() => {
      useGameStore.setState(game, true);
      useMultiplayerStore.setState(multiplayer, true);
    });
    open("/game/first?mode=host");
    await waitFor(() => expect(ServerSocket.returned).toHaveLength(2), { timeout: 10_000 });
    await act(async () => ServerSocket.returned[1].receive("GameStarted", { ...started("ROOM01", names), state_revision: 3 }));
    await waitFor(() => expect(useGameStore.getState().gameState).not.toBeNull());
    expect([...shown]).toEqual(["Ben"]);
  } finally {
    stops.forEach((stop) => stop());
  }
}, 30_000);
