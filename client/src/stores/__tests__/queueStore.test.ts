import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { QueueMatchView } from "../../adapter/types";
import { useMultiplayerStore } from "../multiplayerStore";
import type { AmbientLobbyFrame, LobbySource } from "../multiplayerStore";
import { useQueueStore } from "../queueStore";

const pair = (overrides: Partial<QueueMatchView> = {}): QueueMatchView => ({
  pair_id: "p1",
  format: "Standard",
  host_queue_id: "h1",
  guest_queue_id: "g1",
  host_name: "Alice",
  guest_name: "Bob",
  game_code: null,
  ...overrides,
});

describe("queueStore", () => {
  beforeEach(() => {
    useQueueStore.setState({
      status: "queued",
      format: "Standard",
      originUrl: "wss://broker.example",
      queueId: "h1",
      claimToken: "tok",
      pairId: null,
      role: null,
      gameCode: null,
      counts: {},
    });
    useMultiplayerStore.setState({ showToast: () => {}, toasts: new Map() });
  });

  it("recognises the host's pair and exposes the private claim token", () => {
    useQueueStore.getState().handleFrame({
      kind: "queueMatched",
      pair: pair(),
    });
    const s = useQueueStore.getState();
    expect(s.status).toBe("matched");
    expect(s.role).toBe("host");
    expect(s.pairId).toBe("p1");
    expect(s.claimToken).toBe("tok");
  });

  it("recognises the guest's pair and carries the game code", () => {
    useQueueStore.setState({ queueId: "g1" });
    useQueueStore.getState().handleFrame({
      kind: "queueMatched",
      pair: pair({ game_code: "ABC123" }),
    });
    const s = useQueueStore.getState();
    expect(s.status).toBe("matched");
    expect(s.role).toBe("guest");
    expect(s.gameCode).toBe("ABC123");
  });

  it("requeues on opponent_left and resets to idle on expiry", () => {
    useQueueStore.setState({ status: "matched", pairId: "p1", role: "guest", gameCode: "ABC123" });
    useQueueStore.getState().handleFrame({
      kind: "queuePairCancelled",
      pairId: "p1",
      reason: "opponent_left",
    });
    expect(useQueueStore.getState().status).toBe("queued");

    useQueueStore.setState({ status: "matched", pairId: "p1", role: "guest" });
    useQueueStore.getState().handleFrame({
      kind: "queuePairCancelled",
      pairId: "p1",
      reason: "expired",
    });
    expect(useQueueStore.getState().status).toBe("idle");
  });

  it("releases the host queue membership once the claim carries a game code", () => {
    const ensure = vi
      .spyOn(useMultiplayerStore.getState(), "ensureSubscriptionSocket")
      .mockResolvedValue(null);
    useQueueStore.getState().handleFrame({
      kind: "queueMatched",
      pair: pair({ game_code: "ABC123" }),
    });
    expect(useQueueStore.getState().status).toBe("idle");
    expect(useQueueStore.getState().pairId).toBeNull();
    expect(ensure).toHaveBeenCalledWith("wss://broker.example");
  });

  it("tracks waiting counts from QueueUpdate", () => {
    useQueueStore.getState().handleFrame({
      kind: "queueUpdate",
      queues: [{ format: "Standard", waiting: 2 }],
    });
    expect(useQueueStore.getState().counts).toEqual({ Standard: 2 });
  });

  it("scopes waiting counts to the watched lobby source", () => {
    let listener: ((frame: AmbientLobbyFrame, source: LobbySource) => void) | null = null;
    const detach = vi.fn();
    vi.spyOn(useMultiplayerStore.getState(), "subscribeAmbientLobby").mockImplementation(
      (fn) => {
        listener = fn;
        return detach;
      },
    );
    const sourceA: LobbySource = { url: "wss://source-a", name: "Source A", origin: "user" };
    const sourceB: LobbySource = { url: "wss://source-b", name: "Source B", origin: "user" };
    const stop = useQueueStore.getState().watchCounts("wss://source-a");
    expect(listener).not.toBeNull();
    listener!(
      { kind: "queueUpdate", queues: [{ format: "Standard", waiting: 3 }] },
      sourceA,
    );
    expect(useQueueStore.getState().counts).toEqual({ Standard: 3 });
    listener!(
      { kind: "queueUpdate", queues: [{ format: "Modern", waiting: 9 }] },
      sourceB,
    );
    expect(useQueueStore.getState().counts).toEqual({ Standard: 3 });
    stop();
    expect(detach).toHaveBeenCalled();
    expect(useQueueStore.getState().counts).toEqual({});
  });

  afterEach(() => {
    vi.restoreAllMocks();
    useQueueStore.getState().clearLocal();
  });

  function fakeSocket() {
    const target = new EventTarget();
    const ws = Object.assign(target, {
      readyState: 1,
      send: vi.fn(),
    });
    return ws;
  }

  it("reserves one pending join and ignores a concurrent second click", async () => {
    const ws = fakeSocket();
    const detachLobby = vi.fn();
    const detachAmbient = vi.fn();
    const showToast = vi.fn();
    vi.spyOn(useMultiplayerStore.getState(), "ensureSubscriptionSocket")
      .mockResolvedValue({ ws } as never);
    vi.spyOn(useMultiplayerStore.getState(), "subscribeLobby")
      .mockResolvedValue(detachLobby);
    vi.spyOn(useMultiplayerStore.getState(), "subscribeAmbientLobby")
      .mockReturnValue(detachAmbient);
    vi.spyOn(useMultiplayerStore.getState(), "showToast").mockImplementation(showToast);
    useQueueStore.setState({ status: "idle", counts: {}, hostHandoffPending: false });

    const first = useQueueStore.getState().join("Standard", "wss://broker.test");
    const second = useQueueStore.getState().join("Modern", "wss://broker.test");
    expect(useQueueStore.getState().status).toBe("joining");
    expect(await second).toBe(false);
    await vi.waitFor(() => expect(ws.send).toHaveBeenCalledTimes(1));
    expect(JSON.parse(ws.send.mock.calls[0][0] as string)).toMatchObject({
      type: "JoinQueue",
      data: { format: "Standard" },
    });
    ws.dispatchEvent(new MessageEvent("message", {
      data: JSON.stringify({
        type: "QueueJoined",
        data: { queue_id: "q1", claim_token: "tok", format: "Standard" },
      }),
    }));
    expect(await first).toBe(true);
    expect(useQueueStore.getState().status).toBe("queued");
  });

  it("settles a refused admission back to idle and detaches listeners", async () => {
    const ws = fakeSocket();
    const detachLobby = vi.fn();
    const detachAmbient = vi.fn();
    const showToast = vi.fn();
    vi.spyOn(useMultiplayerStore.getState(), "ensureSubscriptionSocket")
      .mockResolvedValue({ ws } as never);
    vi.spyOn(useMultiplayerStore.getState(), "subscribeLobby")
      .mockResolvedValue(detachLobby);
    vi.spyOn(useMultiplayerStore.getState(), "subscribeAmbientLobby")
      .mockReturnValue(detachAmbient);
    vi.spyOn(useMultiplayerStore.getState(), "showToast").mockImplementation(showToast);
    useQueueStore.setState({ status: "idle", counts: {}, hostHandoffPending: false });

    const pending = useQueueStore.getState().join("Standard", "wss://broker.test");
    await vi.waitFor(() => expect(ws.send).toHaveBeenCalledTimes(1));
    ws.dispatchEvent(new MessageEvent("message", {
      data: JSON.stringify({ type: "Error", data: { message: "queue is full" } }),
    }));
    expect(await pending).toBe(false);
    expect(useQueueStore.getState().status).toBe("idle");
    expect(detachLobby).toHaveBeenCalled();
    expect(detachAmbient).toHaveBeenCalled();
    expect(showToast).toHaveBeenCalled();
  });

  it("clears local membership when the admitted socket closes", async () => {
    const ws = fakeSocket();
    const showToast = vi.fn();
    vi.spyOn(useMultiplayerStore.getState(), "ensureSubscriptionSocket")
      .mockResolvedValue({ ws } as never);
    vi.spyOn(useMultiplayerStore.getState(), "subscribeLobby")
      .mockResolvedValue(vi.fn());
    vi.spyOn(useMultiplayerStore.getState(), "subscribeAmbientLobby")
      .mockReturnValue(vi.fn());
    vi.spyOn(useMultiplayerStore.getState(), "showToast").mockImplementation(showToast);
    useQueueStore.setState({ status: "idle", counts: {}, hostHandoffPending: false });

    const pending = useQueueStore.getState().join("Standard", "wss://broker.test");
    await vi.waitFor(() => expect(ws.send).toHaveBeenCalledTimes(1));
    ws.dispatchEvent(new MessageEvent("message", {
      data: JSON.stringify({
        type: "QueueJoined",
        data: { queue_id: "q1", claim_token: "tok", format: "Standard" },
      }),
    }));
    expect(await pending).toBe(true);
    ws.dispatchEvent(new Event("close"));
    expect(useQueueStore.getState().status).toBe("idle");
    expect(showToast).toHaveBeenCalled();
  });
});
