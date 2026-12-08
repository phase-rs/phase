import { afterEach, expect } from "vitest";

import { WebSocketAdapter } from "../ws-adapter";

/**
 * An attached adapter pings on a real interval until it is disposed. One left
 * alive by a test can tick after the file's DOM is torn down and fail the whole
 * run, so call this once at the top of a test file that completes a handshake.
 */
export function disposePingingAdaptersAfterEach(): void {
  const pingingAdapters = new Set<WebSocketAdapter>();
  const pingOwner = WebSocketAdapter.prototype as unknown as {
    startPing(this: WebSocketAdapter): void;
  };
  const startPing = pingOwner.startPing;
  // A renamed method would leave nothing tracked and the hook below passing.
  if (typeof startPing !== "function") throw new Error("WebSocketAdapter.startPing is gone");
  pingOwner.startPing = function () {
    pingingAdapters.add(this);
    startPing.call(this);
  };

  afterEach(() => {
    for (const pinging of pingingAdapters) pinging.dispose();
    const leaked = [...pingingAdapters].filter(
      (pinging) => (pinging as unknown as { pingInterval: unknown }).pingInterval !== null,
    );
    pingingAdapters.clear();
    expect(leaked).toHaveLength(0);
  });
}
