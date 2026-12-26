import { afterEach, expect, it, vi } from "vitest";

import { scheduleFlightFrame } from "../flightFrame.ts";

afterEach(() => vi.restoreAllMocks());

it.each(["read", "write"] as const)("keeps the other flights going when one flight's %s throws", (stage) => {
  let flush: FrameRequestCallback | undefined;
  vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
    flush = callback;
    return 1;
  });
  const logged = vi.spyOn(console, "error").mockImplementation(() => {});
  const fail = () => {
    throw new Error("broken flight");
  };
  const sibling = vi.fn();
  scheduleFlightFrame(stage === "read" ? fail : () => fail);
  scheduleFlightFrame(() => sibling);

  flush!(0);

  expect(sibling).toHaveBeenCalledTimes(1);
  expect(logged).toHaveBeenCalledTimes(1);
});
