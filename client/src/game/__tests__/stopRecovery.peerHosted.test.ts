import { EventEmitter } from "node:events";
import { expect, it, vi } from "vitest";

import { P2PGuestAdapter } from "../../adapter/p2p-adapter";
import type { GameState } from "../../adapter/types";
import i18n from "../../i18n";
import { decodeWireMessage, encodeWireMessage, WIRE_PROTOCOL_VERSION, type P2PMessage } from "../../network/protocol";
import type { TransportConnection, TransportPeer } from "../../network/transport";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { buildPassOffer, gameStateFactory } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction, processRemoteUpdate } from "../dispatch";

vi.mock("idb-keyval", () => ({
  createStore: vi.fn(() => ({})),
  del: vi.fn().mockResolvedValue(undefined),
  get: vi.fn().mockResolvedValue(undefined),
  set: vi.fn().mockResolvedValue(undefined),
}));

// The guest uses the real session, codec, submission slot and reconnect logic.
class GuestChannel extends EventEmitter implements TransportConnection {
  readonly peer = "host-peer";
  readonly sent: Promise<P2PMessage>[] = [];
  open = true;

  send(data: unknown): void {
    if (!(data instanceof Uint8Array)) throw new Error("Expected peer wire bytes");
    this.sent.push(decodeWireMessage(data));
  }

  close(): void {
    if (!this.open) return;
    this.open = false;
    this.emit("close");
  }

  async deliver(frame: P2PMessage): Promise<void> {
    this.emit("data", await encodeWireMessage(frame));
  }
}

it.each([
  { title: "keeps the Stop retry notice after a peer host accepts a pass and loses the reply", sendStop: false },
  { title: "keeps the Stop retry notice after a sent peer Stop loses its reply", sendStop: true },
])("$title", async ({ sendStop }) => {
  const initial = new GuestChannel();
  const reconnected = new GuestChannel();
  reconnected.open = false;
  const peer: TransportPeer = {
    id: "guest-peer",
    destroyed: false,
    disconnected: false,
    connect() {
      queueMicrotask(() => {
        reconnected.open = true;
        reconnected.emit("open");
      });
      return reconnected;
    },
    destroy() {},
    reconnect() {},
    on() { return this; },
    once() { return this; },
    off() { return this; },
  };
  const adapter = new P2PGuestAdapter({ player: { main_deck: [], sideboard: [] } }, peer, initial.peer, initial);
  const store = useGameStore.getState();
  const toast = useAppNotificationStore.getState();
  const { activePlayerId, setActivePlayerId } = useMultiplayerStore.getState();
  const deliveries: Promise<void>[] = [];
  const unsubscribe = adapter.onEvent((event) => {
    if (event.type === "playerIdentity") setActivePlayerId(event.playerId);
    if (event.type === "stateChanged") {
      deliveries.push(processRemoteUpdate(event.snapshot, event.events, event.logEntries));
    }
  });
  abandonPendingDispatches();
  store.reset();
  toast.clearNotification();

  const board = gameStateFactory.withPlayers(0, 1, 2).onTurn(3).priority(1).build();
  const passOffer = buildPassOffer();
  const offered: GameState = {
    ...board,
    derived: { ...board.derived, ...passOffer },
    auto_pass: { 1: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
  };
  const accepted: GameState = {
    ...offered, priority_player: 2, waiting_for: { type: "Priority", data: { player: 2 } },
    derived: { ...board.derived, pass_destination: null },
  };
  const ended: GameState = { ...accepted, auto_pass: {} };
  try {
    await adapter.initialize();
    const initialized = adapter.initializeGame();
    await initial.deliver({
      type: "game_setup", wireProtocolVersion: WIRE_PROTOCOL_VERSION, assignedPlayerId: 1,
      playerToken: "seat-one", revision: 1, state: offered, events: [], legalActions: [{ type: "PassPriority" }],
    });
    await initialized;
    useGameStore.setState({ adapter, gameMode: "p2p-join" });
    store.commitEngineSnapshot(await adapter.getSnapshot());

    const pass = sendStop ? null : dispatchAction({ type: "PassPriority" }, 1).catch((error: unknown) => error);
    if (pass) {
      await vi.waitFor(async () => {
        const submissions = (await Promise.all(initial.sent)).filter((frame) => frame.type === "interaction");
        expect(submissions).toEqual([expect.objectContaining({ senderPlayerId: 1, submission: passOffer.pass_submission })]);
      });
    }
    const stop = dispatchAction({ type: "CancelAutoPass" }, 1).catch((error: unknown) => error);
    if (sendStop) {
      await vi.waitFor(async () => {
        const actions = (await Promise.all(initial.sent)).filter((frame) => frame.type === "action");
        expect(actions).toEqual([expect.objectContaining({
          senderPlayerId: 1, action: { type: "CancelAutoPass" }, requestId: expect.any(Number),
        })]);
      });
    }
    // Drop the in-flight reply. The host may have received Stop without applying it.
    initial.close();
    const stopResult = await stop;
    expect(stopResult).toMatchObject({ code: sendStop ? "ACTION_OUTCOME_UNKNOWN" : "ACTION_NOT_SENT" });
    const retryNotice = useAppNotificationStore.getState().notification;
    expect(retryNotice).toMatchObject({
      title: i18n.t("actionError.stopUnconfirmed"),
      description: i18n.t("actionError.stopAgain"),
      persistent: true,
    });
    if (pass) {
      expect(await pass).toMatchObject({ code: "ACTION_OUTCOME_UNKNOWN" });
      expect((await Promise.all(initial.sent)).some((frame) => frame.type === "action")).toBe(false);
    }

    await vi.waitFor(async () => {
      expect(await Promise.all(reconnected.sent)).toContainEqual(expect.objectContaining({
        type: "reconnect", playerToken: "seat-one",
      }));
    }, { timeout: 3000 });
    await reconnected.deliver({
      type: "reconnect_ack", wireProtocolVersion: WIRE_PROTOCOL_VERSION, assignedPlayerId: 1,
      revision: 2, state: accepted, legalActions: [],
    });
    await vi.waitFor(() => expect(useGameStore.getState().gameState?.priority_player).toBe(2));
    expect(useAppNotificationStore.getState().notification).toBe(retryNotice);

    await reconnected.deliver({ type: "state_update", revision: 3, state: ended, events: [], legalActions: [] });
    await vi.waitFor(() => expect(useGameStore.getState().gameState?.auto_pass).toEqual({}));
    await Promise.all(deliveries);
    expect(useAppNotificationStore.getState().notification).toBeNull();
  } finally {
    unsubscribe();
    abandonPendingDispatches();
    adapter.dispose();
    store.reset();
    useMultiplayerStore.setState({ activePlayerId });
    toast.clearNotification();
  }
});
