import { beforeEach, describe, expect, it } from "vitest";

import type { QueueMatchView } from "../../adapter/types";
import { useMultiplayerStore } from "../multiplayerStore";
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

  it("tracks waiting counts from QueueUpdate", () => {
    useQueueStore.getState().handleFrame({
      kind: "queueUpdate",
      queues: [{ format: "Standard", waiting: 2 }],
    });
    expect(useQueueStore.getState().counts).toEqual({ Standard: 2 });
  });
});
