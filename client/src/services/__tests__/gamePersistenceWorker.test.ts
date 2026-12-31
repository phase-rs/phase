import "fake-indexeddb/auto";
import { createStore, get } from "idb-keyval";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SaveReply, SaveRequest } from "../gamePersistenceWorker";

const store = createStore("phase-game-state", "phase-game-state");
const envelope = {
  state: { waiting_for: { type: "Priority", data: { player: 0 } }, turn_number: 3 },
  precast_shortcut_runtime: { private: [1, 2] },
  block_history_format: 1,
};

describe("game persistence worker", () => {
  const scope = {
    onmessage: null as ((event: MessageEvent<SaveRequest>) => Promise<void>) | null,
    postMessage: vi.fn<(reply: SaveReply) => void>(),
  };

  beforeEach(async () => {
    vi.resetModules();
    scope.postMessage.mockClear();
    vi.stubGlobal("self", scope);
    // The worker installs its handler and opens IndexedDB at module evaluation.
    await import("../gamePersistenceWorker");
    await vi.waitFor(() => expect(scope.postMessage).toHaveBeenCalledWith({ type: "ready" }));
    scope.postMessage.mockClear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  async function send(id: number, key: string, value: unknown) {
    if (!scope.onmessage) throw new Error("Missing worker handler");
    await scope.onmessage(new MessageEvent("message", { data: { id, key, json: JSON.stringify(value) } }));
  }

  it("acknowledges the complete trusted object only after transaction completion", async () => {
    const key = "phase-game:worker-commit";
    const put = IDBObjectStore.prototype.put;
    const completed = vi.fn();
    vi.spyOn(IDBObjectStore.prototype, "put").mockImplementationOnce(function (this: IDBObjectStore, value, key) {
      this.transaction.addEventListener("complete", completed);
      return put.call(this, value, key);
    });
    await send(1, key, envelope);
    expect(scope.postMessage).toHaveBeenCalledExactlyOnceWith({ type: "result", id: 1, saved: true });
    expect(completed).toHaveBeenCalledBefore(scope.postMessage);
    expect(await get(key, store)).toEqual(envelope);
  });

  it("refuses completed matches and legacy game-over checkpoints", async () => {
    const key = "phase-game:worker-terminal";
    await send(1, key, { state: { ...envelope.state, match_phase: "Completed" } });
    await send(2, key, { state: { waiting_for: { type: "GameOver" } } });
    expect(scope.postMessage.mock.calls).toEqual([
      [{ type: "result", id: 1, saved: false }],
      [{ type: "result", id: 2, saved: false }],
    ]);
    expect(await get(key, store)).toBeUndefined();
  });

  it("reports an aborted transaction without overwriting the prior save", async () => {
    const key = "phase-game:worker-abort";
    await send(1, key, envelope);
    const put = IDBObjectStore.prototype.put;
    vi.spyOn(IDBObjectStore.prototype, "put").mockImplementationOnce(function (this: IDBObjectStore, value, key) {
      const request = put.call(this, value, key);
      request.onsuccess = () => this.transaction.abort();
      return request;
    });
    await send(2, key, { state: { ...envelope.state, turn_number: 4 } });
    expect(scope.postMessage).toHaveBeenLastCalledWith({ type: "error", id: 2, message: expect.any(String) });
    expect(await get(key, store)).toEqual(envelope);
  });
});
