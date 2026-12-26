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
      countsByServer: {},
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

  it("hands the guest to the table with the queued-deck flag", () => {
    vi.spyOn(useMultiplayerStore.getState(), "ensureSubscriptionSocket").mockResolvedValue(null);
    useQueueStore.setState({
      status: "matched",
      pairId: "p1",
      role: "guest",
      gameCode: "ABC123",
      originUrl: "wss://broker.example",
    });
    expect(useQueueStore.getState().acceptMatch()).toBe(
      "/multiplayer?join=ABC123@wss%3A%2F%2Fbroker.example&queue=1",
    );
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

  it("releases the host queue membership once the claim carries a game code", async () => {
    const ws = fakeSocket();
    const ensure = vi
      .spyOn(useMultiplayerStore.getState(), "ensureSubscriptionSocket")
      .mockResolvedValue({ ws } as never);
    vi.spyOn(useMultiplayerStore.getState(), "subscribeLobby")
      .mockResolvedValue(vi.fn());
    vi.spyOn(useMultiplayerStore.getState(), "subscribeAmbientLobby")
      .mockReturnValue(vi.fn());
    useQueueStore.getState().handleFrame({
      kind: "queueMatched",
      pair: pair({ game_code: "ABC123" }),
    });
    expect(useQueueStore.getState().status).toBe("idle");
    expect(useQueueStore.getState().pairId).toBeNull();
    await vi.waitFor(() =>
      expect(ws.send).toHaveBeenCalledWith(JSON.stringify({ type: "LeaveQueue" })),
    );
    expect(ensure).toHaveBeenCalledWith("wss://broker.example");

    // The host can queue again on the same connection.
    const again = useQueueStore.getState().join("Standard", "wss://broker.example");
    await vi.waitFor(() =>
      expect(ws.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"JoinQueue"'),
      ),
    );
    ws.dispatchEvent(new MessageEvent("message", {
      data: JSON.stringify({
        type: "QueueJoined",
        data: { queue_id: "q2", claim_token: "tok2", format: "Standard" },
      }),
    }));
    expect(await again).toBe(true);
    expect(useQueueStore.getState().status).toBe("queued");
  });

  it("tracks waiting counts from QueueUpdate", () => {
    useQueueStore.getState().handleFrame({
      kind: "queueUpdate",
      queues: [{ format: "Standard", waiting: 2 }],
    });
    expect(useQueueStore.getState().countsByServer["wss://broker.example"]).toEqual({
      Standard: 2,
    });
  });

  it("keeps waiting counts per lobby source across panel mounts", () => {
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
    expect(useQueueStore.getState().countsByServer["wss://source-a"]).toEqual({ Standard: 3 });
    listener!(
      { kind: "queueUpdate", queues: [{ format: "Modern", waiting: 9 }] },
      sourceB,
    );
    expect(useQueueStore.getState().countsByServer["wss://source-b"]).toBeUndefined();
    stop();
    expect(detach).toHaveBeenCalled();
    // The last counts stay readable when the panel reopens on that server,
    // and switching servers writes under the new server's key.
    expect(useQueueStore.getState().countsByServer["wss://source-a"]).toEqual({ Standard: 3 });
    const stopB = useQueueStore.getState().watchCounts("wss://source-b");
    listener!(
      { kind: "queueUpdate", queues: [{ format: "Modern", waiting: 5 }] },
      sourceB,
    );
    expect(useQueueStore.getState().countsByServer["wss://source-b"]).toEqual({ Modern: 5 });
    expect(useQueueStore.getState().countsByServer["wss://source-a"]).toEqual({ Standard: 3 });
    stopB();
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
    useQueueStore.setState({ status: "idle", countsByServer: {}, hostHandoffPending: false });

    const first = useQueueStore.getState().join("Standard", "wss://broker.test");
    const second = useQueueStore.getState().join("Modern", "wss://broker.test");
    expect(useQueueStore.getState().status).toBe("joining");
    expect(await second).toBe(false);
    await vi.waitFor(() => expect(ws.send).toHaveBeenCalledTimes(1));
    expect(JSON.parse(ws.send.mock.calls[0][0] as string)).toMatchObject({
      type: "JoinQueue",
      data: { format: "Standard", only_face_no_ub: true, deck_has_ub: false },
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
    useQueueStore.setState({ status: "idle", countsByServer: {}, hostHandoffPending: false });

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
    useQueueStore.setState({ status: "idle", countsByServer: {}, hostHandoffPending: false });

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

  it("withdraws a timed-out join and allows a fresh join on the same connection", async () => {
    vi.useFakeTimers();
    try {
      const ws = fakeSocket();
      const showToast = vi.fn();
      vi.spyOn(useMultiplayerStore.getState(), "ensureSubscriptionSocket")
        .mockResolvedValue({ ws } as never);
      vi.spyOn(useMultiplayerStore.getState(), "subscribeLobby")
        .mockResolvedValue(vi.fn());
      vi.spyOn(useMultiplayerStore.getState(), "subscribeAmbientLobby")
        .mockReturnValue(vi.fn());
      vi.spyOn(useMultiplayerStore.getState(), "showToast").mockImplementation(showToast);
      useQueueStore.setState({ status: "idle", countsByServer: {}, hostHandoffPending: false });

      const pending = useQueueStore.getState().join("Standard", "wss://broker.test");
      await vi.advanceTimersByTimeAsync(0);
      expect(ws.send).toHaveBeenCalledTimes(1);
      expect(JSON.parse(ws.send.mock.calls[0][0] as string)).toMatchObject({
        type: "JoinQueue",
      });

      await vi.advanceTimersByTimeAsync(10_000);
      expect(await pending).toBe(false);
      expect(ws.send).toHaveBeenLastCalledWith(JSON.stringify({ type: "LeaveQueue" }));
      expect(useQueueStore.getState().status).toBe("idle");

      // A late admission after the timeout must not resurrect the entry.
      ws.dispatchEvent(new MessageEvent("message", {
        data: JSON.stringify({
          type: "QueueJoined",
          data: { queue_id: "q1", claim_token: "tok", format: "Standard" },
        }),
      }));
      expect(useQueueStore.getState().status).toBe("idle");

      // Joining again on the same connection works.
      const again = useQueueStore.getState().join("Standard", "wss://broker.test");
      await vi.advanceTimersByTimeAsync(0);
      expect(ws.send).toHaveBeenLastCalledWith(
        expect.stringContaining('"type":"JoinQueue"'),
      );
      ws.dispatchEvent(new MessageEvent("message", {
        data: JSON.stringify({
          type: "QueueJoined",
          data: { queue_id: "q2", claim_token: "tok2", format: "Standard" },
        }),
      }));
      expect(await again).toBe(true);
      expect(useQueueStore.getState().status).toBe("queued");
    } finally {
      vi.useRealTimers();
    }
  });
});
