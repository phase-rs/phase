import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { CardSupportBadge } from "../CardSupportBadge";

const checkDeckCompatibility = vi.hoisted(() => vi.fn().mockRejectedValue(new Error("no engine")));

// An engine that fails at once: the real hook would ask it and then schedule a retry.
vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ cardDbLoaded: true, checkDeckCompatibility }),
  subscribeSharedCardDbReady: () => () => {},
}));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("card support in a suite that does not opt in", () => {
  it("asks no engine and schedules no retry for a mounted badge", async () => {
    vi.useFakeTimers();
    const { container } = render(<CardSupportBadge cardName="Shock" />);
    await vi.advanceTimersByTimeAsync(0);

    expect(checkDeckCompatibility).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
    expect(container).toBeEmptyDOMElement();
  });
});
