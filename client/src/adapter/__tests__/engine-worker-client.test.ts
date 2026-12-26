import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { EngineWorkerClient } from "../engine-worker-client";
import type { GameEvent } from "../types";

const notifyEngineSlow = vi.hoisted(() => vi.fn());
vi.mock("../../game/engineRecovery", () => ({
  notifyEngineSlow,
}));

/**
 * Controllable stand-in for the engine Web Worker. Captures posted messages
 * and lets a test decide whether (and when) to reply, so we can exercise the
 * watchdog timeout that surfaces a slow-operation dialog while preserving the
 * in-flight request for a late worker response.
 */
class MockWorker {
  /** The most recently constructed instance, so a test can drive its replies. */
  static last: MockWorker | undefined;

  onmessage: ((e: MessageEvent) => void) | null = null;
  onerror: ((e: ErrorEvent) => void) | null = null;
  readonly posted: Array<Record<string, unknown>> = [];
  /** The transfer list posted beside each message, in `posted` order. */
  readonly transfers: Array<Transferable[] | undefined> = [];

  constructor() {
    MockWorker.last = this;
  }

  postMessage(msg: Record<string, unknown>, transfer?: Transferable[]): void {
    this.posted.push(msg);
    this.transfers.push(transfer);
  }

  terminate(): void {}

  /** Simulate a `result` reply for a previously-posted request id. */
  replyResult(id: number, data: unknown): void {
    this.onmessage?.({ data: { type: "result", id, data } } as MessageEvent);
  }

  /** Simulate a typed failure reply for a previously-posted request id. */
  replyError(
    id: number,
    message: string,
    actionRejection?: unknown,
  ): void {
    this.onmessage?.({
      data: { type: "error", id, message, actionRejection },
    } as MessageEvent);
  }

  /** Simulate failure to load or execute the worker script itself. */
  emitError(message: string): void {
    this.onerror?.({ message } as ErrorEvent);
  }
}

function currentWorker(): MockWorker {
  if (!MockWorker.last) throw new Error("no MockWorker constructed yet");
  return MockWorker.last;
}

beforeEach(() => {
  vi.stubGlobal("Worker", MockWorker);
});

describe("EngineWorkerClient initialization", () => {
  it("resolves normally when the worker initializes before the deadline", async () => {
    vi.useFakeTimers();
    const client = new EngineWorkerClient();
    const promise = client.initialize();
    const worker = currentWorker();
    const reqId = worker.posted[0].id as number;

    worker.replyResult(reqId, null);

    await expect(promise).resolves.toBeUndefined();
    await vi.advanceTimersByTimeAsync(30_000);
  });

  it("rejects when WASM initialization returns a typed worker error", async () => {
    const client = new EngineWorkerClient();
    const promise = client.initialize();
    const worker = currentWorker();
    const reqId = worker.posted[0].id as number;

    worker.replyError(reqId, "WASM initialization failed");

    await expect(promise).rejects.toThrow("WASM initialization failed");
  });

  it("rejects when the worker script fails during initialization", async () => {
    const client = new EngineWorkerClient();
    const promise = client.initialize();

    currentWorker().emitError("Worker script failed to load");

    await expect(promise).rejects.toThrow("Worker script failed to load");
  });

  it("rejects when the worker never responds to initialization", async () => {
    vi.useFakeTimers();
    const client = new EngineWorkerClient();
    const promise = client.initialize();
    const rejection = expect(promise).rejects.toThrow(
      "Engine worker init timed out after 30000ms",
    );

    await vi.advanceTimersByTimeAsync(30_000);

    await rejection;
  });
});

afterEach(() => {
  vi.useRealTimers();
  notifyEngineSlow.mockClear();
  vi.unstubAllGlobals();
});

describe("EngineWorkerClient request timeout", () => {
  it("notifies on a slow gameplay round-trip but keeps the request alive", async () => {
    vi.useFakeTimers();
    const client = new EngineWorkerClient();

    const promise = client.getState();
    let settled = false;
    promise.then(
      () => {
        settled = true;
      },
      () => {
        settled = true;
      },
    );
    const worker = currentWorker();
    const reqId = worker.posted[0].id as number;

    await vi.advanceTimersByTimeAsync(60_000);

    expect(notifyEngineSlow).toHaveBeenCalledWith("getState-timeout");
    expect(settled).toBe(false);

    worker.replyResult(reqId, { stack: [] });
    await expect(promise).resolves.toEqual({ stack: [] });
  });

  it("does not false-reject when the worker replies before the timeout, and clears the timer", async () => {
    vi.useFakeTimers();
    const client = new EngineWorkerClient();

    const promise = client.getState();
    const worker = currentWorker();
    const reqId = worker.posted[0].id as number;

    // Slow-but-completing reply at 30s — well within the 60s watchdog.
    await vi.advanceTimersByTimeAsync(30_000);
    worker.replyResult(reqId, { stack: [] });

    await expect(promise).resolves.toEqual({ stack: [] });

    // Pushing past the original deadline must not re-settle or throw: the
    // settle path cleared the watchdog timer. A still-pending timer would
    // fire here and reject an already-resolved promise (an unhandled
    // rejection that fails the run).
    await vi.advanceTimersByTimeAsync(60_000);
    await expect(promise).resolves.toEqual({ stack: [] });
  });
});

describe("EngineWorkerClient local-seat legal actions", () => {
  it.each([
    ["getLegalActions", (c: EngineWorkerClient) => c.getLegalActions(2)],
    ["getSnapshot", (c: EngineWorkerClient) => c.getSnapshot(2)],
    ["resumeRestoredGameState", (c: EngineWorkerClient) => c.resumeRestoredGameState(2)],
    ["resumeMultiplayerHostState", (c: EngineWorkerClient) => c.resumeMultiplayerHostState("{}", 2)],
  ])("%s posts the viewer id the caller names", async (type, call) => {
    const client = new EngineWorkerClient();
    const pending = call(client);
    const worker = currentWorker();
    const posted = worker.posted[0];

    expect(posted).toMatchObject({ type, viewerId: 2 });

    worker.replyResult(posted.id as number, null);
    await pending;
    client.dispose();
  });
});

describe("EngineWorkerClient viewer transition projection", () => {
  it("posts the viewer id and event slice to the transition endpoint", async () => {
    const client = new EngineWorkerClient();
    const events: GameEvent[] = [{ type: "GameStarted" }];
    const pending = client.getViewerTransitionSnapshot(1, events, []);
    const worker = currentWorker();
    const posted = worker.posted[0];

    expect(posted).toMatchObject({
      type: "getViewerTransitionSnapshot",
      viewerId: 1,
      events,
      logEntries: [],
    });

    const answer = {
      state: { state: { waiting_for: { type: "Priority", player: 1 } } },
      actions: [],
      autoPassRecommended: false,
      events,
    };
    worker.replyResult(posted.id as number, answer);

    await expect(pending).resolves.toEqual(answer);
    client.dispose();
  });

  it("surfaces recoverable Rust validation errors from the transition endpoint", async () => {
    const client = new EngineWorkerClient();
    const pending = client.getViewerTransitionSnapshot(256, [], []);
    const worker = currentWorker();
    const requestId = worker.posted[0].id as number;

    worker.replyError(requestId, "INVALID_VIEWER_ID: 256 exceeds u8 range");

    await expect(pending).rejects.toThrow("INVALID_VIEWER_ID: 256 exceeds u8 range");
    client.dispose();
  });

  it("does not treat malformed event input as a successful snapshot", async () => {
    const client = new EngineWorkerClient();
    const pending = client.getViewerTransitionSnapshot(0, [], []);
    const worker = currentWorker();
    const requestId = worker.posted[0].id as number;

    worker.replyError(requestId, "INVALID_TRANSITION_EVENTS: invalid event payload");

    await expect(pending).rejects.toThrow("INVALID_TRANSITION_EVENTS: invalid event payload");
    client.dispose();
  });
});

describe("EngineWorkerClient canonical card names", () => {
  it("posts the name list to the canonical-name endpoint", async () => {
    const client = new EngineWorkerClient();
    const pending = client.canonicalCardNames(["Revival/Revenge"]);
    const worker = currentWorker();
    const posted = worker.posted[0];

    expect(posted).toMatchObject({
      type: "canonicalCardNames",
      names: ["Revival/Revenge"],
    });

    worker.replyResult(posted.id as number, ["Revival // Revenge"]);

    await expect(pending).resolves.toEqual(["Revival // Revenge"]);
    client.dispose();
  });
});

describe("EngineWorkerClient card-data loading", () => {
  it("posts the card-data bytes with their buffer on the transfer list", async () => {
    const client = new EngineWorkerClient();
    const view = new TextEncoder().encode('{"forest":{}}');
    const pending = client.loadCardDb(view);
    const worker = currentWorker();
    const posted = worker.posted[0];

    expect(posted).toEqual({ type: "loadCardDb", cardData: view, id: posted.id });
    expect(posted.cardData).toBe(view);
    expect(worker.transfers[0]).toHaveLength(1);
    expect(worker.transfers[0]![0]).toBe(view.buffer);

    worker.replyResult(posted.id as number, 7);

    await expect(pending).resolves.toBe(7);
    client.dispose();
  });
});

describe("EngineWorkerClient LLM decisions", () => {
  it("posts the settings revision and both clocks with a build and a reply", async () => {
    const clock = { wallMs: 1_700_000_000_000, monotonicMs: 4_321 };
    const client = new EngineWorkerClient();
    const built = client.buildLlmDecisionRequest("Medium", 1, "{}", "[]", 3, clock);
    const resolved = client.getAiActionProposalFromLlmResponse(
      1, "fp", 7, "Anthropic", 200, "{}", clock,
    );
    const worker = currentWorker();
    const [build, reply] = worker.posted;

    expect(build).toMatchObject({
      type: "buildLlmDecisionRequest",
      difficulty: "Medium",
      playerId: 1,
      endpointJson: "{}",
      historyJson: "[]",
      settingsRevision: 3,
      clock,
    });
    expect(reply).toMatchObject({
      type: "getAiActionProposalFromLlmResponse",
      playerId: 1,
      fingerprint: "fp",
      threadTurn: 7,
      provider: "Anthropic",
      status: 200,
      responseBody: "{}",
      clock,
    });

    worker.replyResult(build?.id as number, null);
    worker.replyResult(reply?.id as number, null);
    await expect(built).resolves.toBeNull();
    await expect(resolved).resolves.toBeNull();
    client.dispose();
  });
});

describe("EngineWorkerClient structured action rejections", () => {
  it("preserves engine rejection metadata and stale disposition", async () => {
    const client = new EngineWorkerClient();
    const promise = client.submitAction(0, { type: "PassPriority" });
    const worker = currentWorker();
    const reqId = worker.posted[0].id as number;
    const rejection = {
      code: "stale_action" as const,
      disposition: "stale" as const,
      message: "That action is based on outdated game state.",
      related_object_ids: [7],
    };

    worker.replyError(reqId, rejection.message, rejection);

    await expect(promise).rejects.toMatchObject({
      code: "STALE_ACTION",
      recoverable: false,
      rejection,
    });
  });

  it("rejects a malformed DTO without surfacing its untrusted message", async () => {
    const client = new EngineWorkerClient();
    const promise = client.submitAction(0, { type: "PassPriority" });
    const worker = currentWorker();
    const reqId = worker.posted[0].id as number;

    worker.replyError(reqId, "untrusted diagnostic", {
      code: "stale_action",
      disposition: "invalid",
      message: "untrusted diagnostic",
      related_object_ids: [7],
    });

    await expect(promise).rejects.toMatchObject({
      code: "ACTION_REJECTED",
      message: "The engine rejected that action.",
      rejection: undefined,
    });
  });
});
