import { vi } from "vitest";

/** FIFO per game. Shared readers overlap, but cannot overtake a waiting exclusive save. */
export function installCheckpointLocks() {
  const queues = new Map<string, { exclusive: Promise<void>; all: Promise<void> }>();
  vi.stubGlobal("navigator", { locks: {
    request(name: string, options: LockOptions, run: () => Promise<unknown>) {
      const queue = queues.get(name) ?? { exclusive: Promise.resolve(), all: Promise.resolve() };
      const shared = options.mode === "shared";
      const result = (shared ? queue.exclusive : queue.all).then(run);
      const done = result.then(() => {}, () => {});
      queues.set(name, shared
        ? { exclusive: queue.exclusive, all: Promise.all([queue.all, done]).then(() => {}) }
        : { exclusive: done, all: done });
      return result;
    },
  } });
}
