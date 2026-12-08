import { beforeEach, describe, expect, it, vi } from "vitest";

import { AiWorkerPool } from "../ai-worker-pool";

const workerHarness = vi.hoisted(() => ({
  workers: Array.from({ length: 2 }, () => ({
    initialize: vi.fn().mockResolvedValue(undefined),
    loadCardDb: vi.fn().mockResolvedValue(1),
    loadCardDbFromUrl: vi.fn().mockResolvedValue(1),
    restoreState: vi.fn().mockResolvedValue(undefined),
    getAiScoredCandidates: vi.fn(),
    dispose: vi.fn(),
  })),
  nextWorker: 0,
}));
const { workers } = workerHarness;

vi.mock("../engine-worker-client", () => ({
  EngineWorkerClient: class {
    constructor() {
      return workerHarness.workers[workerHarness.nextWorker++];
    }
  },
}));

describe("AiWorkerPool", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    workerHarness.nextWorker = 0;
  });

  it("encodes a card-data subset once and transfers each worker its own copy", async () => {
    const encode = vi.spyOn(TextEncoder.prototype, "encode");
    try {
      const json = '{"bounded card":{}}';
      const pool = new AiWorkerPool(2);

      await pool.loadCardDbText(json);

      expect(encode).toHaveBeenCalledOnce();
      const sent = workers.map((worker) => {
        expect(worker.loadCardDb).toHaveBeenCalledOnce();
        return worker.loadCardDb.mock.calls[0]![0] as Uint8Array;
      });
      expect(sent.map((cardData) => new TextDecoder().decode(cardData))).toEqual([json, json]);
      expect(sent[0]!.buffer).not.toBe(sent[1]!.buffer);
      for (const cardData of sent) expect(cardData.byteLength).toBe(cardData.buffer.byteLength);
      expect(pool.isCardDbLoaded).toBe(true);
    } finally {
      encode.mockRestore();
    }
  });

  it("merges score-only candidates without minting or dispatching an action", async () => {
    const pass = { type: "PassPriority" } as const;
    workers[0].getAiScoredCandidates.mockResolvedValue([[pass, 1]]);
    workers[1].getAiScoredCandidates.mockResolvedValue([[pass, 3]]);

    const pool = new AiWorkerPool(2);
    await pool.initialize();

    expect(await pool.getAiScoredCandidates("{}", "VeryHard", 1)).toEqual([[pass, 2]]);
  });

  it("invalidates score batches superseded while awaiting the pool lock", async () => {
    let completeFirst!: () => void;
    const first = new Promise<void>((resolve) => {
      completeFirst = resolve;
    });
    workers[0].restoreState.mockReturnValueOnce(first);
    workers[0].getAiScoredCandidates.mockResolvedValue([]);
    workers[1].getAiScoredCandidates.mockResolvedValue([]);
    const pool = new AiWorkerPool(2);

    const stale = pool.getAiScoredCandidates("old", "VeryHard", 0);
    const current = pool.getAiScoredCandidates("current", "VeryHard", 0);
    completeFirst();

    await expect(stale).resolves.toBeNull();
    await expect(current).resolves.toEqual([]);
  });

  it("does not score after disposal while waiting for the pool lock", async () => {
    let completeFirst!: () => void;
    const first = new Promise<void>((resolve) => {
      completeFirst = resolve;
    });
    workers[0].restoreState.mockReturnValueOnce(first);
    const pool = new AiWorkerPool(2);

    const scoring = pool.getAiScoredCandidates("{}", "VeryHard", 0);
    await Promise.resolve();
    const queued = pool.getAiScoredCandidates("{}", "VeryHard", 0);
    pool.dispose();
    completeFirst();

    await expect(scoring).resolves.toBeNull();
    await expect(queued).resolves.toBeNull();
    expect(workers[0].dispose).toHaveBeenCalledOnce();
    expect(workers[1].dispose).toHaveBeenCalledOnce();
  });
});
