/// <reference lib="dom" />
import type { Page } from "@playwright/test";

export interface LayoutSettle {
  sample<T>(read: () => Promise<T>): Promise<T | undefined>;
  stop(): Promise<void>;
}

/** Watch the hook's delayed pass from before the input. The rail timeout only
 * schedules reserve on the next frame; allow that frame's observers to rearm it.
 * Keep the page's own clock (including Playwright's stepped draw clock). */
export async function watchLayoutSettle(page: Page, delay: 450 | 600): Promise<LayoutSettle> {
  const probe = await page.evaluateHandle((delay) => {
    const start = window.setTimeout;
    const cancel = window.clearTimeout;
    const pending = new Set<number>();
    let generation = 0;
    let painted = 0;
    window.setTimeout = new Proxy(start, {
      apply(target, receiver, args) {
        const [callback, ms, ...rest] = args;
        if (ms !== delay || typeof callback !== "function") return Reflect.apply(target, receiver, args);
        generation++;
        const id = start(function (this: Window, ...params: unknown[]) {
          pending.delete(id);
          const pass = generation;
          Reflect.apply(callback, this, params);
          requestAnimationFrame(() => requestAnimationFrame(() => {
            if (!pending.size && pass === generation) painted = pass;
          }));
        }, ms, ...rest);
        pending.add(id);
        return id;
      },
    });
    window.clearTimeout = new Proxy(cancel, {
      apply(target, receiver, args) {
        pending.delete(args[0]);
        return Reflect.apply(target, receiver, args);
      },
    });
    return {
      ready: () => painted === generation && !pending.size ? painted : 0,
      restore: () => { window.setTimeout = start; window.clearTimeout = cancel; },
    };
  }, delay);
  return {
    async sample<T>(read: () => Promise<T>) {
      const before = await probe.evaluate((probe) => probe.ready());
      if (!before) return undefined;
      const value = await read();
      return await probe.evaluate((probe) => probe.ready()) === before ? value : undefined;
    },
    async stop() {
      await probe.evaluate((probe) => probe.restore());
      await probe.dispose();
    },
  };
}
