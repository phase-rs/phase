/**
 * Focused tests for the `P2PHostAdapter` ↔ `BrokerClient` integration —
 * specifically the unregister-timing invariants (reviewer G4):
 *   - Fires exactly once, after `initializeGame` succeeds.
 *   - Does NOT fire when `initializeGame` throws.
 * Plus the `startNow()` escape hatch that resolves the guest-deck gate.
 *
 * The WASM engine is mocked end-to-end so a push on `initializeGame`'s
 * resolver is the only way the gate opens.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type Peer from "peerjs";
import type { DataConnection } from "peerjs";

import { P2PHostAdapter } from "../p2p-adapter";
import type { BrokerClient } from "../../services/brokerClient";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import { WIRE_PROTOCOL_VERSION } from "../../network/protocol";

// See p2p-adapter-multiplayer.test.ts — bypass CompressionStream because it
// doesn't drain under fake timers in happy-dom. `protocol.test.ts` covers
// the real wire format.
vi.mock("../../network/protocol", async (orig) => {
  const real = await orig<typeof import("../../network/protocol")>();
  const SENTINEL = 0xff;
  return {
    ...real,
    encodeWireMessage: async (msg: unknown) => {
      const bytes = new TextEncoder().encode(JSON.stringify(msg));
      const out = new Uint8Array(1 + bytes.length);
      out[0] = SENTINEL;
      out.set(bytes, 1);
      return out;
    },
    decodeWireMessage: async (bytes: Uint8Array) => {
      if (bytes[0] !== SENTINEL) throw new Error(`unexpected wire format: 0x${bytes[0].toString(16)}`);
      return real.validateMessage(JSON.parse(new TextDecoder().decode(bytes.subarray(1))));
    },
  };
});


const mocks = vi.hoisted(() => {
  const getViewerSnapshot = vi.fn(async (pid: number) => ({
    state: { filteredFor: pid },
    actions: [],
    autoPassRecommended: false,
  }));
  return {
    initializeMultiplayerHostGame: vi.fn(async () => ({ events: [] })),
    getLegalActions: vi.fn(async () => ({
      actions: [],
      autoPassRecommended: false,
    })),
    getLegalActionsForViewer: vi.fn(async (_pid: number) => ({
      actions: [],
      autoPassRecommended: false,
    })),
    getFilteredState: vi.fn(async (pid: number) => ({ filteredFor: pid })),
    getViewerSnapshot,
    getViewerTransitionSnapshot: vi.fn(async (pid: number, events: unknown[], logEntries: unknown[]) => ({
      ...(await getViewerSnapshot(pid)),
      events,
      logEntries,
    })),
    projectSeatView: vi.fn(async (stateJson: string) => {
      const state = JSON.parse(stateJson) as {
        seats: Array<{ type: string }>;
        format: unknown;
        gameStarted: boolean;
      };
      return {
        seats: state.seats,
        format: state.format,
        isFull: state.seats.every((seat) => seat.type !== "WaitingHuman"),
        gameStarted: state.gameStarted,
      };
    }),
    setMultiplayerMode: vi.fn(async (_enabled: boolean) => undefined),
  };
});

// Mirrors `p2p-adapter-multiplayer.test.ts`: the host acquires its engine via
// `getHostAdapter()`, and teardown goes through `releaseHostSession()`.
vi.mock("../wasm-adapter", () => {
  const createEngine = () => ({
    initialize: vi.fn(async () => undefined),
    initializeMultiplayerHostGame: mocks.initializeMultiplayerHostGame,
    submitAction: vi.fn(async () => ({ events: [] })),
    // The host's guest admission is fail-closed on the engine's sidecar bound, so
    // an engine mock without this method would kick every guest in this suite.
    admitDeckPrintings: vi.fn(async (printings: unknown) => printings ?? []),
    getState: vi.fn(async () => ({})),
    getLegalActions: mocks.getLegalActions,
    getLegalActionsForViewer: mocks.getLegalActionsForViewer,
    getFilteredState: mocks.getFilteredState,
    getViewerSnapshot: mocks.getViewerSnapshot,
    getViewerTransitionSnapshot: mocks.getViewerTransitionSnapshot,
    projectSeatView: mocks.projectSeatView,
    setMultiplayerMode: mocks.setMultiplayerMode,
    releaseHostSession: vi.fn(async (_claimed: boolean) => undefined),
    dispose: vi.fn(),
  });
  return {
    WasmAdapter: vi.fn().mockImplementation(createEngine),
    getHostAdapter: vi.fn(createEngine),
    createHostSessionOwner: vi.fn(() => Symbol("test-host-session-owner")),
  };
});

interface FakePeer {
  on(event: string, handler: (conn: DataConnection) => void): void;
  off(event: string, handler: (conn: DataConnection) => void): void;
  connect(): never;
  destroy(): void;
}

function createFakePeer(): {
  peer: FakePeer;
  onGuestConnected: (handler: (conn: DataConnection) => void) => () => void;
  emitConnection: (conn: DataConnection) => void;
} {
  const handlers = new Set<(conn: DataConnection) => void>();
  return {
    peer: {
      on() {},
      off() {},
      connect() {
        throw new Error("not used in tests");
      },
      destroy() {},
    },
    onGuestConnected(handler) {
      handlers.add(handler);
      return () => handlers.delete(handler);
    },
    emitConnection(conn) {
      for (const h of handlers) h(conn);
    },
  };
}

class FakeOpenableConnection extends FakeDataConnection {
  private openHandlers = new Set<() => void>();
  override on(event: string, handler: (...args: unknown[]) => void): this {
    if (event === "open") {
      this.openHandlers.add(handler as () => void);
      return this;
    }
    return super.on(event, handler);
  }
  fireOpen() {
    for (const h of this.openHandlers) h();
  }
}

function makeBrokerMock(): BrokerClient & {
  unregister: ReturnType<typeof vi.fn>;
} {
  const unregister = vi.fn(async (_code: string) => undefined);
  return {
    serverInfo: {
      version: "",
      buildCommit: "",
      protocolVersion: 1,
      mode: "LobbyOnly",
    },
    registerHost: vi.fn(async () => ({
      gameCode: "GAME01",
      playerToken: "tok",
    })),
    updateMetadata: vi.fn(),
    unregister,
    close: vi.fn(),
  };
}

function makeHost(
  broker?: BrokerClient,
  brokerGameCode?: string,
  playerCount = 2,
) {
  const { peer, onGuestConnected, emitConnection } = createFakePeer();
  const hostDeck = {
    player: { main_deck: ["Mountain"], sideboard: [] },
    opponent: { main_deck: ["Forest"], sideboard: [] },
    ai_decks: [],
  };
  const adapter = new P2PHostAdapter(
    hostDeck,
    peer as unknown as Peer,
    onGuestConnected,
    playerCount,
    undefined,
    undefined,
    5_000,
    broker,
    true,
    brokerGameCode,
  );
  return { adapter, emitConnection };
}

beforeEach(() => {
  mocks.initializeMultiplayerHostGame.mockClear();
  mocks.initializeMultiplayerHostGame.mockImplementation(async () => ({ events: [] }));
  mocks.getLegalActions.mockClear();
  mocks.getFilteredState.mockClear();
  mocks.setMultiplayerMode.mockClear();
});

afterEach(() => {
  vi.clearAllMocks();
});

describe("P2PHostAdapter — broker integration", () => {
  it("rejects construction when broker is set without a brokerGameCode", () => {
    const broker = makeBrokerMock();
    const { peer, onGuestConnected } = createFakePeer();
    const hostDeck = {
      player: { main_deck: [], sideboard: [] },
      opponent: { main_deck: [], sideboard: [] },
      ai_decks: [],
    };
    expect(
      () =>
        new P2PHostAdapter(
          hostDeck,
          peer as unknown as Peer,
          onGuestConnected,
          2,
          undefined,
          undefined,
          5_000,
          broker,
          true,
        ),
    ).toThrow("brokerGameCode is required");
  });

  it("fires broker.unregister exactly once after initializeGame succeeds", async () => {
    const broker = makeBrokerMock();
    const { adapter, emitConnection } = makeHost(broker, "GAME01");
    await adapter.initialize();

    // Connect one guest and send its deck so the guest-deck gate resolves.
    const conn = new FakeOpenableConnection();
    emitConnection(conn as unknown as DataConnection);
    conn.fireOpen();
    await conn.simulateData({
      type: "guest_deck",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      deckData: {
        player: { main_deck: ["Forest"], sideboard: [] },
      },
    });

    await adapter.initializeGame();
    // Allow the fire-and-forget `.unregister(...)` chain to settle.
    await new Promise((r) => setTimeout(r, 0));

    expect(broker.unregister).toHaveBeenCalledTimes(1);
    expect(broker.unregister).toHaveBeenCalledWith("GAME01");
  });

  it("does NOT call broker.unregister when initializeGame throws", async () => {
    const broker = makeBrokerMock();
    mocks.initializeMultiplayerHostGame.mockRejectedValueOnce(new Error("WASM panic"));
    const { adapter, emitConnection } = makeHost(broker, "GAME01");
    await adapter.initialize();

    const conn = new FakeOpenableConnection();
    emitConnection(conn as unknown as DataConnection);
    conn.fireOpen();
    await conn.simulateData({
      type: "guest_deck",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      deckData: {
        player: { main_deck: ["Forest"], sideboard: [] },
      },
    });

    await expect(adapter.initializeGame()).rejects.toThrow("WASM panic");
    await new Promise((r) => setTimeout(r, 0));

    // Critical: when engine-init fails, leaving the lobby entry alive
    // means the 5-minute `check_expired` backstop eventually reaps it
    // — but a clobbered unregister here would orphan the broker with
    // a "lobby gone, engine failed to start" stuck state.
    expect(broker.unregister).not.toHaveBeenCalled();
  });

  it("works without a broker (pure-PeerJS room) — no unregister attempted", async () => {
    const { adapter, emitConnection } = makeHost();
    await adapter.initialize();

    const conn = new FakeOpenableConnection();
    emitConnection(conn as unknown as DataConnection);
    conn.fireOpen();
    await conn.simulateData({
      type: "guest_deck",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      deckData: {
        player: { main_deck: ["Forest"], sideboard: [] },
      },
    });

    await expect(adapter.initializeGame()).resolves.toBeDefined();
  });

  it("startNow() resolves the guest-deck gate so initializeGame runs with partial seats", async () => {
    // 3-seat room: one guest has joined and submitted a deck (opens
    // `guestDecks.size = 1`), but seat 2's guest hasn't dialed in yet.
    // Without `startNow()`, `initializeGame` would wait indefinitely for
    // seat 2. `startNow()` unblocks it so the host can launch with the
    // seat count that actually showed up.
    const { adapter, emitConnection } = makeHost(undefined, undefined, 3);
    await adapter.initialize();

    const conn = new FakeOpenableConnection();
    emitConnection(conn as unknown as DataConnection);
    conn.fireOpen();
    await conn.simulateData({
      type: "guest_deck",
      wireProtocolVersion: WIRE_PROTOCOL_VERSION,
      deckData: {
        player: { main_deck: ["Forest"], sideboard: [] },
      },
    });

    const initPromise = adapter.initializeGame();
    // Without `startNow()`, initializeGame would hang on the
    // `guestDecks.size < playerCount - 1` gate (1 < 2).
    adapter.startNow();

    await expect(initPromise).resolves.toBeDefined();
  });
});
