/**
 * GamePage — the server's awaited-seat list, through the page's own `onWsEvent`
 * to the real stores and popup, and through the real WebSocketAdapter for the
 * frames that arrive right after GameStarted or a withheld state.
 */
import type { ReactNode } from "react";
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type NavigateFunction, MemoryRouter, Route, Routes, useNavigate } from "react-router";

import { GamePage } from "../GamePage.tsx";
import { PROTOCOL_VERSION, WebSocketAdapter, type WsAdapterEvent } from "../../adapter/ws-adapter.ts";
import { processRemoteUpdate } from "../../game/dispatch.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { playerToastKey, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";

class MockWebSocket extends EventTarget {
  static OPEN = 1;
  static CLOSED = 3;
  static last: MockWebSocket | null = null;
  readyState = MockWebSocket.OPEN;
  binaryType: BinaryType = "blob";
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: ((event?: CloseEvent) => void) | null = null;
  send = vi.fn();
  close = vi.fn();
  constructor(public url: string) {
    super();
    MockWebSocket.last = this;
  }
  dispatchSynthetic(type: "message" | "close", data?: string) {
    if (type === "message" && data !== undefined) {
      const handler = this.onmessage;
      this.onmessage = null;
      this.dispatchEvent(new MessageEvent("message", { data }));
      this.onmessage = handler;
      handler?.({ data });
    } else if (type === "close") {
      this.onclose?.();
      this.dispatchEvent(new CloseEvent("close"));
    }
  }
}
vi.stubGlobal("WebSocket", MockWebSocket);

const SERVER_HELLO = JSON.stringify({
  type: "ServerHello",
  data: { server_version: "0.0.0-test", build_commit: "test", protocol_version: PROTOCOL_VERSION, mode: "Full" },
});

let onWsEvent: ((event: WsAdapterEvent) => void) | undefined;
let navigate: NavigateFunction | undefined;

function CaptureNavigate() {
  navigate = useNavigate();
  return null;
}

vi.mock("../../providers/GameProvider.tsx", () => ({
  GameProvider: (props: { children: ReactNode; onWsEvent?: (event: WsAdapterEvent) => void }) => {
    onWsEvent = props.onWsEvent;
    return <>{props.children}</>;
  },
}));
vi.mock("../../game/dispatch.ts", async (original) => ({
  ...(await original<typeof import("../../game/dispatch.ts")>()),
  dispatchAction: vi.fn(), dispatchResolveAll: vi.fn(),
  restoreGameState: vi.fn(), currentSnapshot: new Map(),
}));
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

const game = useGameStore.getState();
const multiplayer = useMultiplayerStore.getState();
const preferences = usePreferencesStore.getState();
const table = gameStateFactory.withPlayers(0, 1, 2, 3).priority(0).build({ match_phase: "InGame", game_number: 1 });
const duel = gameStateFactory.withPlayers(0, 1).priority(0).build();
const five = gameStateFactory.withPlayers(0, 1, 2, 3, 4).priority(0).build();

/** The board of a server game, committed at `seq`. */
function showBoard(seq: number, eliminated: number[], base = table) {
  useGameStore.setState({
    gameId: "seats",
    gameMode: "online",
    gameState: { ...base, eliminated_players: eliminated },
    waitingFor: base.waiting_for,
    lastCommittedSeq: seq,
  });
}

const send = (event: WsAdapterEvent) => act(() => onWsEvent?.(event));
const awaiting = (...seats: { playerId: number; graceSeconds: number }[]) =>
  send({ type: "awaitedSeats", seats });
const awaited = () => [...useMultiplayerStore.getState().disconnectedPlayers].sort();
const toastOf = (seat: number) => useMultiplayerStore.getState().toasts.get(playerToastKey(seat));
const toastMessage = (seat: number) => toastOf(seat)?.message;
const popup = () => screen.queryByText("Waiting for opponent to reconnect...");

function frame(ws: MockWebSocket, type: string, data: unknown) {
  ws.dispatchSynthetic("message", JSON.stringify({ type, data }));
}

/** The server's two messages about one change: the old notice, then the list. */
function notice(ws: MockWebSocket, type: string, player: number, seats: number[]) {
  act(() => {
    frame(ws, type, { player, grace_seconds: 60 });
    frame(ws, "AwaitedSeats", { seats: seats.map((seat) => ({ player: seat, grace_seconds: 60 })) });
  });
}

function withhold(ws: MockWebSocket) {
  act(() => frame(ws, "StateWithheld", {
    state_revision: 2,
    withheld: { type: "StateUpdate" },
    reason: "The game state is too large to send.",
  }));
}

function update(ws: MockWebSocket, state: typeof table, eliminated: number[]) {
  act(() => frame(ws, "StateUpdate", {
    state_revision: 3,
    state: { ...state, eliminated_players: eliminated },
    events: [],
  }));
}

/** Passes priority through the same adapter; the command must reach the server. */
async function expectPlayable(adapter: WebSocketAdapter, ws: MockWebSocket) {
  const actions = () => ws.send.mock.calls
    .filter(([raw]) => typeof raw === "string" && JSON.parse(raw).type === "Action");
  expect(actions()).toHaveLength(0);
  adapter.submitAction({ type: "PassPriority" }, 0).catch(() => {});
  await vi.waitFor(() => expect(actions()).toHaveLength(1));
}

/** A real adapter bootstrapped on a synthetic socket, feeding this page. */
async function connectAdapter(state = table) {
  MockWebSocket.last = null;
  const adapter = new WebSocketAdapter(
    "wss://example.test/ws",
    "join",
    { main_deck: [], sideboard: [] },
    "GAME01",
    undefined,
    undefined,
    undefined,
    { stateCodecSessionProvider: null },
  );
  adapter.onEvent((event) => {
    if (event.type === "stateDelivery") {
      useMultiplayerStore.getState().setStateWithheld(event.withheld);
    }
    onWsEvent?.(event);
  });
  let ws!: MockWebSocket;
  await act(async () => {
    const initialized = adapter.initialize();
    await Promise.resolve();
    ws = MockWebSocket.last!;
    ws.dispatchSynthetic("message", SERVER_HELLO);
    for (let turn = 0; turn < 10; turn++) await Promise.resolve();
    frame(ws, "GameStarted", {
      state_revision: 1,
      state: { ...state, eliminated_players: [] },
      your_player: 0,
    });
    await initialized;
  });
  return { adapter, ws };
}

beforeEach(() => {
  MockWebSocket.last = null;
  act(() => {
    showBoard(1, []);
    useMultiplayerStore.setState({
      activePlayerId: 0,
      isSpectator: false,
      playerNames: new Map([[1, "Ann"], [2, "Ben"], [3, "Cat"]]),
    });
    usePreferencesStore.setState({
      multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true,
      animationSpeedMultiplier: 0,
    });
  });
  render(
    <MemoryRouter initialEntries={["/game/seats?mode=join"]}>
      <CaptureNavigate />
      <Routes><Route path="/game/:id" element={<GamePage />} /></Routes>
    </MemoryRouter>,
  );
});

afterEach(() => {
  cleanup();
  onWsEvent = undefined;
  navigate = undefined;
  act(() => {
    useGameStore.setState(game, true);
    useMultiplayerStore.setState(multiplayer, true);
    usePreferencesStore.setState(preferences, true);
  });
});

it("announces the monarch from a socket update and keeps the line across connection loss", async () => {
  const { adapter, ws } = await connectAdapter();
  const unsubscribe = adapter.onEvent((event) => {
    if (event.type === "stateChanged") {
      void processRemoteUpdate(event.snapshot, event.events, event.logEntries, event.rewindTargets);
    }
  });
  try {
    expect(screen.queryByText("(Seat 2) is now the monarch.")).not.toBeInTheDocument();
    await act(async () => {
      frame(ws, "StateUpdate", { state_revision: 2, state: { ...table, monarch: 1 }, events: [] });
    });

    const line = await screen.findByText("(Seat 2) is now the monarch.");
    const status = line.closest('[role="status"]');
    expect(status).toHaveTextContent(/^Ann \(Seat 2\) is now the monarch\.$/);
    expect(status).toHaveAttribute("aria-live", "polite");

    const committedBoard = useGameStore.getState().gameState;
    act(() => {
      ws.readyState = MockWebSocket.CLOSED;
      ws.dispatchSynthetic("close");
    });

    expect(screen.getByText("Connection lost")).toBeInTheDocument();
    expect(useGameStore.getState().gameState).toBe(committedBoard);
    expect(screen.getByText("(Seat 2) is now the monarch.")).toBe(line);
    expect(status).toHaveTextContent(/^Ann \(Seat 2\) is now the monarch\.$/);
  } finally {
    unsubscribe();
    adapter.dispose();
  }
});

describe("GamePage — the server's awaited seats", () => {
  it("marks and counts down every listed seat", () => {
    awaiting({ playerId: 2, graceSeconds: 120 }, { playerId: 3, graceSeconds: 90 });

    expect(awaited()).toEqual([2, 3]);
    expect(toastMessage(2)).toContain("Ben");
    expect(toastMessage(3)).toContain("Cat");
    expect(popup()).toBeInTheDocument();
  });

  it("replaces the marked and counted-down seats with each new list, never adds", () => {
    awaiting({ playerId: 2, graceSeconds: 120 }, { playerId: 3, graceSeconds: 120 });
    awaiting({ playerId: 3, graceSeconds: 120 });
    expect(awaited()).toEqual([3]);
    expect(toastMessage(2)).toBeUndefined();
    expect(toastMessage(3)).toContain("Cat");
    expect(popup()).toBeInTheDocument();

    awaiting();
    expect(awaited()).toEqual([]);
    expect(toastMessage(3)).toBeUndefined();
    expect(popup()).toBeNull();
  });

  it("keeps the popup and toasts steady when the same seats are listed again with other seconds", () => {
    awaiting({ playerId: 1, graceSeconds: 60 }, { playerId: 2, graceSeconds: 60 });
    const shown = screen.getByText("Waiting for opponent to reconnect...");
    const first = toastOf(1);
    const second = toastOf(2);

    awaiting({ playerId: 1, graceSeconds: 59 }, { playerId: 2, graceSeconds: 59 });

    expect(screen.getByText("Waiting for opponent to reconnect...")).toBe(shown);
    expect(toastOf(1)).toBe(first);
    expect(toastOf(2)).toBe(second);
  });

  it("takes a countdown down at zero seconds, and keeps the popup", () => {
    awaiting({ playerId: 2, graceSeconds: 60 });
    expect(toastMessage(2)).toContain("Ben");
    awaiting({ playerId: 2, graceSeconds: 0 });
    expect(toastOf(2)).toBeUndefined();
    expect(awaited()).toEqual([2]);
    expect(popup()).toBeInTheDocument();
  });

  it("changes neither popup nor countdown on the old disconnect and reconnect notices", () => {
    awaiting({ playerId: 2, graceSeconds: 120 }, { playerId: 3, graceSeconds: 120 });
    send({ type: "opponentDisconnected" });
    send({ type: "opponentReconnected" });

    expect(awaited()).toEqual([2, 3]);
    expect(toastMessage(2)).toContain("Ben");
    expect(toastMessage(3)).toContain("Cat");
    expect(popup()).toBeInTheDocument();
  });

  it("frees the board when the last awaited seat returns after a withheld knockout", async () => {
    const { adapter, ws } = await connectAdapter();
    try {
      notice(ws, "OpponentDisconnected", 1, [1]);
      notice(ws, "OpponentDisconnected", 2, [1, 2]);
      expect(awaited()).toEqual([1, 2]);
      expect(popup()).toBeInTheDocument();

      // Seat 1 is knocked out, but that state is too large to send.
      withhold(ws);
      expect(popup()).toBeInTheDocument();
      notice(ws, "OpponentReconnected", 2, []);
      update(ws, table, [1]);

      expect(awaited()).toEqual([]);
      expect(toastOf(1)).toBeUndefined();
      expect(toastOf(2)).toBeUndefined();
      expect(popup()).toBeNull();
      await expectPlayable(adapter, ws);
    } finally {
      adapter.dispose();
    }
  });

  it("keeps a wait that still runs through a withheld knockout and another seat's return", async () => {
    const { adapter, ws } = await connectAdapter();
    try {
      notice(ws, "OpponentDisconnected", 1, [1]);
      notice(ws, "OpponentDisconnected", 2, [1, 2]);
      notice(ws, "OpponentDisconnected", 3, [1, 2, 3]);
      withhold(ws);
      notice(ws, "OpponentReconnected", 2, [3]);
      update(ws, table, [1]);

      expect(awaited()).toEqual([3]);
      expect(toastOf(1)).toBeUndefined();
      expect(toastOf(2)).toBeUndefined();
      expect(toastMessage(3)).toContain("Cat");
      expect(popup()).toBeInTheDocument();
    } finally {
      adapter.dispose();
    }
  });

  it.each(["the server ends the wait", "the game ends"])(
    "keeps the other countdown when one of two knocked-out humans returns to an AI game, until %s",
    async (ending) => {
      const { adapter, ws } = await connectAdapter(five);
      try {
        notice(ws, "OpponentDisconnected", 1, [1]);
        notice(ws, "OpponentDisconnected", 2, [1, 2]);
        // All three humans are knocked out at once; the AI seats 3 and 4 play on.
        update(ws, five, [0, 1, 2]);
        notice(ws, "OpponentReconnected", 1, [2]);
        expect(awaited()).toEqual([2]);
        expect(toastOf(1)).toBeUndefined();
        expect(toastMessage(2)).toContain("Ben");
        expect(popup()).toBeInTheDocument();

        if (ending === "the game ends") send({ type: "gameOver", winner: 3, reason: "disconnect" });
        else act(() => frame(ws, "AwaitedSeats", { seats: [] }));
        expect(awaited()).toEqual([]);
        expect(toastOf(2)).toBeUndefined();
        expect(popup()).toBeNull();
      } finally {
        adapter.dispose();
      }
    },
  );

  it("clears a popup left from before the viewer's outage when an empty list immediately follows GameStarted", async () => {
    const { adapter, ws } = await connectAdapter();
    try {
      act(() => frame(ws, "AwaitedSeats", { seats: [{ player: 1, grace_seconds: 60 }] }));
      expect(popup()).toBeInTheDocument();

      act(() => {
        frame(ws, "GameStarted", {
          state_revision: 2,
          state: { ...table, eliminated_players: [] },
          your_player: 0,
        });
        frame(ws, "AwaitedSeats", { seats: [] });
      });

      expect(awaited()).toEqual([]);
      expect(toastMessage(1)).toBeUndefined();
      expect(popup()).toBeNull();
    } finally {
      adapter.dispose();
    }
  });

  it("waits for the listed seats for a viewer without a seat", () => {
    act(() => useMultiplayerStore.setState({ activePlayerId: null, isSpectator: true }));
    awaiting({ playerId: 3, graceSeconds: 120 });
    expect(awaited()).toEqual([3]);
    expect(toastMessage(3)).toContain("Cat");
  });

  it.each([
    { seats: 4, state: table, seat: 3 },
    { seats: 2, state: duel, seat: 1 },
  ])("takes countdown and popup down when a game of $seats ends", ({ state, seat }) => {
    act(() => useGameStore.setState({ gameState: state, waitingFor: state.waiting_for }));
    awaiting({ playerId: seat, graceSeconds: 120 });
    expect(popup()).toBeInTheDocument();

    send({ type: "gameOver", winner: 0, reason: "disconnect" });
    expect(awaited()).toEqual([]);
    expect(toastMessage(seat)).toBeUndefined();
    expect(popup()).toBeNull();
  });

  it("takes countdown and popup down when the page moves to another game", async () => {
    awaiting({ playerId: 3, graceSeconds: 120 });
    expect(popup()).toBeInTheDocument();

    await act(async () => navigate?.("/game/next?mode=join"));
    expect(awaited()).toEqual([]);
    expect(toastMessage(3)).toBeUndefined();
    expect(popup()).toBeNull();

    // The page is still there, and waits in the next game.
    awaiting({ playerId: 2, graceSeconds: 120 });
    expect(popup()).toBeInTheDocument();
  });
});
