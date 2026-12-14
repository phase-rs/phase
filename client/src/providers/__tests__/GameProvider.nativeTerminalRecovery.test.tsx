import "fake-indexeddb/auto";
import { act, cleanup, render, renderHook, waitFor } from "@testing-library/react";
import { MemoryRouter, useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { GameProvider } from "../GameProvider";
import { useResumables } from "../../hooks/useResumables";
import { PROTOCOL_VERSION } from "../../adapter/ws-adapter";
import type { WsAdapterEvent } from "../../adapter/ws-adapter";
import { gameStateFactory } from "../../test/factories/gameStateFactory";
import { useGameStore } from "../../stores/gameStore";
import {
  clearGame,
  loadActiveGame,
  saveActiveGame,
  saveGame,
  type ActiveGameMeta,
  type NativeSoloSession,
} from "../../services/gamePersistence";
import {
  commitFullTerminalDelivery,
  loadFullTerminalDelivery,
  type FullTerminalDelivery,
} from "../../services/fullTerminalResult";
import { recoverFullTerminal } from "../../services/fullTerminalRecovery";
import type { PhaseSocketTransport } from "../../services/openPhaseSocket";

// Real Provider, ordinary WebSocketAdapter over the native-engine factory,
// real terminal helpers, localStorage pointer and IndexedDB result ledger. The
// fake bridge only controls wire replies; the page consumer below clears the
// game on display exactly as GamePage does.
vi.mock("idb-keyval", async (original) => {
  const actual = await original<typeof import("idb-keyval")>();
  return { ...actual, set: vi.fn(actual.set) };
});
const controller = vi.hoisted(() => vi.fn(() => ({ start: vi.fn(), stop: vi.fn(), dispose: vi.fn() })));
vi.mock("../../game/controllers/gameLoopController", () => ({ createGameLoopController: controller }));
vi.mock("../../game/dispatch", () => ({
  dispatchAction: vi.fn(), processRemoteUpdate: vi.fn(async () => {}),
  abandonPendingDispatches: vi.fn(),
}));
vi.mock("../../adapter/wasm-adapter", () => ({
  WasmAdapter: class {},
  getSharedAdapter: vi.fn(() => ({ openStateCodecSession: async () => null })),
}));
vi.mock("../../services/nativeEngine", () => ({
  canAttemptNativeEngine: () => true,
  ensureNativeEngine: async () => ({ port: 1 }),
  nativeEngineKeyForCurrentOrigin: () => ({ release: { version: "test" } }),
}));
vi.mock("../../services/nativeEngineSocket", () => ({
  NativeEngineSocket: function NativeEngineSocket() { return new BridgeSocket(); },
}));
vi.mock("../../hooks/useGameplayPreferencesSync", () => ({ useGameplayPreferencesSync: vi.fn() }));
vi.mock("../../audio/AudioManager", () => ({ audioManager: { setContext: vi.fn() } }));
vi.mock("../../services/playerAvatars", () => ({ assignRandomAvatars: () => [] }));

type Request = { type: string; data?: unknown };
type AckOutcome = "reject" | "pending" | "success";
const GAME_ID = "native-terminal-recovery";
/** The local engine's address, which its deliveries are retained under. */
const ENGINE = "native-engine";
let ackOutcome: AckOutcome;
let bootstrap: FullTerminalDelivery | null;
let delivery: FullTerminalDelivery;
let session: NativeSoloSession;
let sockets: BridgeSocket[];
let requests: Request[];
let pendingAcks: BridgeSocket[];

// One shell bridge connection. Every native socket, playable or terminal-only,
// is built by the provider's factory, so all requests are seen here.
class BridgeSocket {
  static OPEN = 1;
  readonly url = "native-engine";
  readyState = 1;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  constructor() {
    sockets.push(this);
    queueMicrotask(() => this.receive({
      type: "ServerHello",
      data: { mode: "Full", protocol_version: PROTOCOL_VERSION, server_version: "test", build_commit: "test" },
    }));
  }
  addEventListener() {}
  removeEventListener() {}
  receive(message: Request) { this.onmessage?.({ data: JSON.stringify(message) }); }
  close() {
    if (this.readyState === 3) return;
    this.readyState = 3;
    queueMicrotask(() => this.onclose?.());
  }
  send(data: string) {
    const message = JSON.parse(data) as Request;
    requests.push(message);
    queueMicrotask(() => {
      switch (message.type) {
        case "BootstrapTerminalDelivery":
          this.receive({ type: "TerminalBootstrapResult", data: bootstrap ? { delivery: bootstrap } : {} });
          break;
        case "ReadTerminalResult":
          this.receive({ type: "TerminalResult", data: { delivery } });
          break;
        case "AckTerminalDelivery":
          if (ackOutcome === "reject") this.onerror?.();
          else if (ackOutcome === "pending") pendingAcks.push(this);
          else this.receive({ type: "TerminalDeliveryAcknowledged", data: { delivery_id: delivery.deliveryId } });
          break;
        case "Reconnect":
          this.receive({ type: "GameStarted", data: {
            state: gameStateFactory.build(), your_player: 0, full_key: session.fullKey,
            game_code: session.gameCode, player_token: session.playerToken,
          } });
          break;
      }
    });
  }
}

let sequence = 0;
beforeEach(async () => {
  localStorage.clear();
  useGameStore.getState().reset();
  vi.clearAllMocks();
  const idb = await import("idb-keyval");
  vi.mocked(idb.set).mockImplementation(
    (await vi.importActual<typeof import("idb-keyval")>("idb-keyval")).set,
  );
  sockets = [];
  requests = [];
  pendingAcks = [];
  ackOutcome = "success";
  const key = { game_code: `NATIVE${++sequence}`, generation: 2 };
  session = { gameCode: key.game_code, playerId: 0, playerToken: "pre-terminal-token", fullKey: key };
  delivery = {
    key, terminalRevision: 7, deliveryId: "native-delivery", credential: "native-credential",
    display: { winner: 0, reason: "Commander victory" },
    finalView: gameStateFactory.build({ waiting_for: { type: "GameOver", data: { winner: 0 } } }),
  };
  bootstrap = null;
  saveActiveGame({ id: GAME_ID, mode: "ai", difficulty: "Medium", nativeSession: session });
});
afterEach(async () => {
  cleanup();
  await act(async () => { for (const socket of sockets) socket.close(); });
  vi.restoreAllMocks();
});

function pointer(): ActiveGameMeta | null {
  return loadActiveGame();
}

/** Mounts the provider with GamePage's display consumer: it clears the game. */
function mountProvider() {
  const displayCleared: Promise<void>[] = [];
  const events = vi.fn((event: WsAdapterEvent) => {
    if (event.type === "terminalDelivery") displayCleared.push(clearGame(GAME_ID));
  });
  const mounted = render(
    <GameProvider gameId={GAME_ID} mode="ai" onWsEvent={events}><div /></GameProvider>,
  );
  return { ...mounted, events, displayCleared: () => Promise.all(displayCleared) };
}

/** Resumes the pointer into a live game and returns its playable socket. */
async function resumeLiveGame() {
  const mounted = mountProvider();
  await waitFor(() => expect(controller).toHaveBeenCalledOnce());
  // A live seat is asked for its terminal result first, then reconnects.
  const types = requests.map(({ type }) => type).filter((type) => type !== "ClientHello");
  expect(types).toEqual(["BootstrapTerminalDelivery", "Reconnect"]);
  return { ...mounted, live: sockets[sockets.length - 1]! };
}

async function reopen() {
  const before = requests.length;
  const mounted = mountProvider();
  const after = () => requests.slice(before).map(({ type }) => type).filter((type) => type !== "ClientHello");
  return { ...mounted, after };
}

describe("native solo terminal recovery across real persistence and reopen", () => {
  it("recovers the server's result on reopen after the local commit failed", async () => {
    const { live, events, unmount } = await resumeLiveGame();
    const idb = await import("idb-keyval");
    vi.mocked(idb.set).mockRejectedValueOnce(new Error("quota exceeded"));
    await act(async () => { live.receive({ type: "TerminalResult", data: { delivery } }); });
    await waitFor(() => expect(events).toHaveBeenCalledWith({
      type: "terminalUnavailable", message: "Failed to retain terminal delivery",
    }));
    expect(events).not.toHaveBeenCalledWith(expect.objectContaining({ type: "terminalDelivery" }));
    expect(requests.map(({ type }) => type)).not.toContain("AckTerminalDelivery");
    expect(pointer()).toEqual({ id: GAME_ID, mode: "ai", difficulty: "Medium", nativeSession: session });
    unmount();
    await act(async () => { for (const socket of sockets) socket.close(); });

    // The server prepared the result and retired the playable key.
    bootstrap = delivery;
    const controllers = controller.mock.calls.length;
    const reopened = await reopen();
    await waitFor(() => expect(reopened.events).toHaveBeenCalledWith({ type: "terminalDelivery", delivery }));
    await waitFor(() => expect(pointer()).toBeNull());
    expect(reopened.after()).toEqual(["BootstrapTerminalDelivery", "AckTerminalDelivery"]);
    expect(requests).toContainEqual({
      type: "BootstrapTerminalDelivery",
      data: { request: { key: session.fullKey, playerToken: session.playerToken, requestId: expect.any(String) } },
    });
    expect(await loadFullTerminalDelivery(ENGINE, delivery.key)).toEqual(delivery);
    expect(controller.mock.calls.length).toBe(controllers);
  });

  it("re-displays the same result and retries the ACK on reopen after the bridge ACK failed", async () => {
    ackOutcome = "reject";
    const { live, events, unmount, displayCleared } = await resumeLiveGame();
    await act(async () => { live.receive({ type: "TerminalResult", data: { delivery } }); });
    await waitFor(() => expect(events).toHaveBeenCalledWith({ type: "terminalDelivery", delivery }));
    await waitFor(() => expect(requests.map(({ type }) => type)).toContain("AckTerminalDelivery"));
    await displayCleared();
    // Displaying the result cleared the game, but not its recovery pointer.
    expect(pointer()).toEqual({
      id: GAME_ID, mode: "ai", difficulty: "Medium", nativeSession: { ...session, terminalOnly: true },
    });
    unmount();
    await act(async () => { for (const socket of sockets) socket.close(); });

    ackOutcome = "success";
    const controllers = controller.mock.calls.length;
    const reopened = await reopen();
    await waitFor(() => expect(reopened.events).toHaveBeenCalledWith({ type: "terminalDelivery", delivery }));
    expect(reopened.events).toHaveBeenCalledWith({
      type: "terminalDelivery", delivery: { ...delivery, finalView: undefined },
    });
    await waitFor(() => expect(pointer()).toBeNull());
    expect(reopened.after()).toEqual(["ReadTerminalResult", "AckTerminalDelivery"]);
    expect(requests[requests.length - 1]).toEqual({
      type: "AckTerminalDelivery",
      data: { delivery_id: delivery.deliveryId, credential: delivery.credential },
    });
    expect(controller.mock.calls.length).toBe(controllers);
  });

  it.each([
    ["the completed game's pointer", null],
    ["a replacement pointer for another game", { id: "rematch", mode: "ai", difficulty: "Medium" }],
    ["a replacement pointer for another native session", {
      id: GAME_ID, mode: "ai", difficulty: "Medium",
      nativeSession: { gameCode: "NEXT", playerId: 0, playerToken: "next-token", fullKey: { game_code: "NEXT", generation: 1 } },
    }],
  ] as const)("preserves %s written while display cleanup is pending and clears matching pointer after navigation through the real resume consumer", async (_case, replacement) => {
    ackOutcome = "pending";
    const { live, events, unmount, displayCleared } = await resumeLiveGame();
    await act(async () => { live.receive({ type: "TerminalResult", data: { delivery } }); });
    await waitFor(() => expect(events).toHaveBeenCalledWith({ type: "terminalDelivery", delivery }));
    await waitFor(() => expect(pendingAcks).toHaveLength(1));

    // Install replacement while display cleanup is pending.
    if (replacement) {
      if (!("nativeSession" in replacement) || !replacement.nativeSession) {
        await saveGame(replacement.id, gameStateFactory.build());
      }
      saveActiveGame(replacement);
    }
    await displayCleared();
    // Replacement is preserved while display cleanup resolves.
    if (replacement) {
      expect(pointer()).toEqual(replacement);
    } else {
      expect(pointer()?.nativeSession).toEqual({ ...session, terminalOnly: true });
    }

    // Unmount before ACK lands to simulate navigation away from the game page (Return to Menu).
    unmount();

    // Mount the real resume consumer in the Menu while ACK is still in flight.
    const menuConsumer = renderHook(
      () => ({ resumables: useResumables(), location: useLocation() }),
      { wrapper: ({ children }) => <MemoryRouter>{children}</MemoryRouter> },
    );

    if (replacement) {
      await waitFor(() => expect(menuConsumer.result.current.resumables.match?.id).toBe(replacement.id));
      expect(menuConsumer.result.current.resumables.retainedResult).toBeNull();
    } else {
      // A terminal-only pointer is not playable, but its retained result stays
      // reachable from the Menu until the acknowledgement lands.
      await waitFor(() => expect(menuConsumer.result.current.resumables.retainedResult?.id).toBe(GAME_ID));
      expect(menuConsumer.result.current.resumables.match).toBeNull();
    }

    await act(async () => {
      pendingAcks[0]!.receive({ type: "TerminalDeliveryAcknowledged", data: { delivery_id: delivery.deliveryId } });
    });
    // Matching pointer is cleared after navigation; replacement pointer is kept.
    await waitFor(() => expect(pointer()).toEqual(replacement));

    if (!replacement) {
      // The acknowledged result's Menu action is gone, and neither stale action
      // can start a fresh match.
      await waitFor(() => expect(menuConsumer.result.current.resumables.retainedResult).toBeNull());
      expect(menuConsumer.result.current.resumables.match).toBeNull();
      act(() => {
        menuConsumer.result.current.resumables.viewRetainedResult();
        menuConsumer.result.current.resumables.resumeMatch();
      });
      expect(pointer()).toBeNull();
      expect(menuConsumer.result.current.location.pathname).toBe("/");
    } else {
      expect(menuConsumer.result.current.resumables.match?.id).toBe(replacement.id);
    }
  });

  it("a mounted Menu learns of a result retained after navigation and loses it once a reopened ACK lands", async () => {
    // Hold the result's IndexedDB commit so retention finishes after Return to Menu.
    const idb = await import("idb-keyval");
    const actualSet = (await vi.importActual<typeof import("idb-keyval")>("idb-keyval")).set;
    let releaseRetention!: () => void;
    const retentionHeld = new Promise<void>((resolve) => { releaseRetention = resolve; });
    vi.mocked(idb.set).mockImplementation(async (key, value, store) => {
      if ((value as { delivery?: Partial<FullTerminalDelivery> } | undefined)?.delivery?.deliveryId === delivery.deliveryId) {
        await retentionHeld;
      }
      return actualSet(key, value, store);
    });
    ackOutcome = "reject";

    // The Menu stays mounted for the whole sequence: it is never remounted.
    const menuConsumer = renderHook(
      () => ({ resumables: useResumables(), location: useLocation() }),
      { wrapper: ({ children }) => <MemoryRouter>{children}</MemoryRouter> },
    );
    await waitFor(() => expect(menuConsumer.result.current.resumables.match?.id).toBe(GAME_ID));

    const { live, unmount } = await resumeLiveGame();
    await act(async () => { live.receive({ type: "TerminalResult", data: { delivery } }); });
    expect(vi.mocked(idb.set)).toHaveBeenCalledWith(expect.anything(), { endpoint: ENGINE, delivery }, expect.anything());
    unmount();
    expect(pointer()?.nativeSession).toEqual(session);
    expect(menuConsumer.result.current.resumables.match?.id).toBe(GAME_ID);

    await act(async () => { releaseRetention(); });
    await waitFor(() => expect(requests.map(({ type }) => type)).toContain("AckTerminalDelivery"));
    expect(await loadFullTerminalDelivery(ENGINE, delivery.key)).toEqual(delivery);
    expect(pointer()?.nativeSession).toEqual({ ...session, terminalOnly: true });

    await waitFor(() => expect(menuConsumer.result.current.resumables.retainedResult?.id).toBe(GAME_ID));
    expect(menuConsumer.result.current.resumables.match).toBeNull();
    act(() => menuConsumer.result.current.resumables.viewRetainedResult());
    expect(menuConsumer.result.current.location.pathname).toBe(`/game/${GAME_ID}`);

    ackOutcome = "success";
    const reopened = await reopen();
    await waitFor(() => expect(reopened.events).toHaveBeenCalledWith({ type: "terminalDelivery", delivery }));
    await waitFor(() => expect(pointer()).toBeNull());
    expect(reopened.after()).toEqual(["ReadTerminalResult", "AckTerminalDelivery"]);
    await waitFor(() => expect(menuConsumer.result.current.resumables.retainedResult).toBeNull());
    expect(menuConsumer.result.current.resumables.match).toBeNull();
  });

  it("preserves failed ACKs in storage and through the real resume consumer", async () => {
    ackOutcome = "pending";
    const { live, events, unmount, displayCleared } = await resumeLiveGame();
    await act(async () => { live.receive({ type: "TerminalResult", data: { delivery } }); });
    await waitFor(() => expect(events).toHaveBeenCalledWith({ type: "terminalDelivery", delivery }));
    await waitFor(() => expect(pendingAcks).toHaveLength(1));

    await displayCleared();
    expect(pointer()?.nativeSession).toEqual({ ...session, terminalOnly: true });

    // Unmount before ACK lands to simulate Return to Menu.
    unmount();

    // Reject the pending ACK (failed ACK).
    await act(async () => {
      pendingAcks[0]!.onerror?.();
    });

    // Pointer is preserved on failed ACK.
    expect(pointer()).toEqual({
      id: GAME_ID, mode: "ai", difficulty: "Medium", nativeSession: { ...session, terminalOnly: true },
    });

    // The Menu still offers the retained result after the failed acknowledgement,
    // and following it re-opens the same game so recovery retries the ACK.
    const menuConsumer = renderHook(
      () => ({ resumables: useResumables(), location: useLocation() }),
      { wrapper: ({ children }) => <MemoryRouter>{children}</MemoryRouter> },
    );
    await waitFor(() => expect(menuConsumer.result.current.resumables.retainedResult?.id).toBe(GAME_ID));
    expect(menuConsumer.result.current.resumables.match).toBeNull();
    act(() => menuConsumer.result.current.resumables.viewRetainedResult());
    expect(menuConsumer.result.current.location.pathname).toBe(`/game/${GAME_ID}`);
    expect(menuConsumer.result.current.location.search).toBe("?mode=ai&difficulty=Medium");
    menuConsumer.unmount();

    ackOutcome = "success";
    const reopened = await reopen();
    await waitFor(() => expect(reopened.events).toHaveBeenCalledWith({ type: "terminalDelivery", delivery }));
    await waitFor(() => expect(pointer()).toBeNull());
    expect(reopened.after()).toEqual(["ReadTerminalResult", "AckTerminalDelivery"]);
  });

  describe("terminal response identity binding", () => {
    const terminalPointer = (): ActiveGameMeta => ({
      id: GAME_ID, mode: "ai", difficulty: "Medium", nativeSession: { ...session, terminalOnly: true },
    });

    it("reports a foreign bootstrap key without committing, acknowledging, or reconnecting", async () => {
      bootstrap = { ...delivery, key: { game_code: "FOREIGN", generation: 1 } };
      const controllers = controller.mock.calls.length;
      const reopened = await reopen();

      await waitFor(() => expect(reopened.events).toHaveBeenCalledWith({
        type: "terminalUnavailable", message: "Mismatched terminal bootstrap key",
      }));
      expect(reopened.after()).toEqual(["BootstrapTerminalDelivery"]);
      expect(reopened.events).not.toHaveBeenCalledWith(expect.objectContaining({ type: "terminalDelivery" }));
      expect(await loadFullTerminalDelivery(ENGINE, bootstrap.key)).toBeNull();
      expect(await loadFullTerminalDelivery(ENGINE, delivery.key)).toBeNull();
      expect(pointer()).toEqual({ id: GAME_ID, mode: "ai", difficulty: "Medium", nativeSession: session });
      expect(controller.mock.calls.length).toBe(controllers);
    });

    it.each([
      ["another credential", { credential: "foreign-credential" }],
      ["another delivery", { deliveryId: "foreign-delivery" }],
    ])("keeps the retained result and pointer when the read returns %s", async (_case, changed) => {
      const retained = delivery;
      await commitFullTerminalDelivery(ENGINE, retained);
      saveActiveGame(terminalPointer());
      delivery = { ...retained, ...changed, display: { winner: 1, reason: "Another game's result" } };
      const reopened = await reopen();

      await waitFor(() => expect(reopened.events).toHaveBeenCalledWith({
        type: "terminalUnavailable", message: "Mismatched terminal delivery read",
      }));
      // No acknowledgement was sent for the foreign reply.
      expect(reopened.after()).toEqual(["ReadTerminalResult"]);
      // Only the retained summary is on screen.
      const published = reopened.events.mock.calls
        .map(([event]) => event)
        .filter((event) => event.type === "terminalDelivery");
      expect(published).toEqual([{ type: "terminalDelivery", delivery: { ...retained, finalView: undefined } }]);
      expect(await loadFullTerminalDelivery(ENGINE, session.fullKey)).toEqual(retained);
      expect(pointer()).toEqual(terminalPointer());
    });

    it("keeps the recovery pointer when the server acknowledges a different delivery", async () => {
      ackOutcome = "pending";
      await commitFullTerminalDelivery(ENGINE, delivery);
      saveActiveGame(terminalPointer());

      const reopened = await reopen();
      await waitFor(() => expect(pendingAcks).toHaveLength(1));
      await act(async () => {
        pendingAcks[0]!.receive({
          type: "TerminalDeliveryAcknowledged",
          data: { delivery_id: "other-delivery-id" },
        });
      });

      expect(reopened.after()).toEqual(["ReadTerminalResult", "AckTerminalDelivery"]);
      expect(reopened.events).toHaveBeenCalledWith({ type: "terminalDelivery", delivery });
      expect(pointer()).toEqual(terminalPointer());
    });
  });

  it("a result an online server retained under the same key is never sent to the local engine", async () => {
    // In the past: an online server's recovery retained its delivery under this session's key.
    const online = "wss://online.example/ws";
    const foreign: FullTerminalDelivery = { ...delivery, deliveryId: "online-delivery", credential: "online-credential" };
    bootstrap = foreign;
    await recoverFullTerminal({
      serverUrl: online, fullKey: session.fullKey, playerToken: "online-token", terminalOnly: false,
      socketFactory: () => new BridgeSocket() as unknown as PhaseSocketTransport,
    }, {
      isCancelled: () => false,
      emit: () => {},
      unreadableMessage: "",
      retainTerminalRoute: () => {},
      releaseTerminalRoute: () => {},
    });
    await waitFor(() => expect(requests.map(({ type }) => type)).toContain("AckTerminalDelivery"));
    const carrying = (list: Request[]) => list.some((request) => JSON.stringify(request).includes("online-credential"));
    const snapshot = requests.length;
    bootstrap = null;

    const reopened = await reopen();
    await waitFor(() => expect(reopened.after()).not.toEqual([]));
    expect(carrying(requests.slice(snapshot))).toBe(false);

    // Reach: the online server was sent its own credential, and the local engine resumed the live game.
    expect(carrying(requests.slice(0, snapshot))).toBe(true);
    await waitFor(() => expect(controller).toHaveBeenCalledOnce());
    expect(reopened.after()).toEqual(["BootstrapTerminalDelivery", "Reconnect"]);
    expect(requests).toContainEqual({
      type: "BootstrapTerminalDelivery",
      data: { request: { key: session.fullKey, playerToken: session.playerToken, requestId: expect.any(String) } },
    });
    expect(carrying(requests.slice(snapshot))).toBe(false);
    expect(await loadFullTerminalDelivery(online, session.fullKey)).toEqual(foreign);
  });
});
