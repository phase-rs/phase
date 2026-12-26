interface HeldLock {
  name: string;
  mode: LockMode;
}

interface QueuedRequest extends HeldLock {
  grant: () => void;
}

/** One manager per origin. Readers can overlap but cannot pass a waiting writer. */
export class FifoWebLocks {
  private held = new Set<HeldLock>();
  private queues = new Map<string, QueuedRequest[]>();

  request<T>(name: string, options: LockOptions, callback: () => Promise<T>): Promise<T> {
    if (options.ifAvailable || options.steal) {
      throw new TypeError("FifoWebLocks models queued requests only");
    }
    const { signal, mode = "exclusive" } = options;
    if (signal?.aborted) return Promise.reject(signal.reason ?? new DOMException("aborted", "AbortError"));

    return new Promise<T>((resolve, reject) => {
      const queue = this.queues.get(name) ?? [];
      const abort = () => {
        const index = queue.indexOf(entry);
        if (index === -1) return;
        queue.splice(index, 1);
        reject(signal?.reason ?? new DOMException("aborted", "AbortError"));
        this.advance(name);
      };
      const entry: QueuedRequest = {
        name, mode,
        grant: () => {
          signal?.removeEventListener("abort", abort);
          this.held.add(entry);
          queueMicrotask(async () => {
            try {
              if (signal?.aborted) throw signal.reason ?? new DOMException("aborted", "AbortError");
              resolve(await callback());
            } catch (error) {
              reject(error);
            } finally {
              this.held.delete(entry);
              this.advance(name);
            }
          });
        },
      };
      signal?.addEventListener("abort", abort, { once: true });
      queue.push(entry);
      this.queues.set(name, queue);
      this.advance(name);
    });
  }

  private advance(name: string): void {
    const queue = this.queues.get(name);
    if (!queue) return;
    while (queue.length) {
      const next = queue[0];
      for (const held of this.held) {
        if (held.name === name && (held.mode === "exclusive" || next.mode === "exclusive")) return;
      }
      queue.shift();
      next.grant();
    }
    this.queues.delete(name);
  }

  query() {
    const describe = ({ name, mode }: HeldLock) => ({ name, mode });
    return Promise.resolve({
      held: [...this.held].map(describe),
      pending: [...this.queues.values()].flatMap((queue) => queue.map(describe)),
    });
  }
}
