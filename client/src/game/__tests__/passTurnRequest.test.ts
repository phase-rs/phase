import { afterEach, describe, expect, it, vi } from "vitest";

import type { PriorityPassingMode } from "../../adapter/types";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { dispatchAction, dispatchActionWhile } from "../dispatch";
import { buildPassTurnRequest, dispatchPassTurn } from "../passTurnRequest";

// The request every mode sent before the reaction-aware Pass turn existed.
const BASE_REQUEST = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } as const;

vi.mock("../dispatch", () => ({
  dispatchAction: vi.fn(),
  dispatchActionWithOutcome: vi.fn(async () => ({ status: "applied" })),
  // The follow-up goes through the same recorder as every other send.
  dispatchActionWhile: vi.fn(),
  captureDispatchBoundary: () => () => true,
  reachedEngine: () => true,
  reportActionError: vi.fn(),
}));

const initialMode = usePreferencesStore.getState().priorityPassingMode;

afterEach(() => {
  usePreferencesStore.setState({ priorityPassingMode: initialMode });
});

describe("buildPassTurnRequest", () => {
  it("Standard builds the base request, byte for byte", () => {
    const request = buildPassTurnRequest("Standard");
    expect(request).toEqual(BASE_REQUEST);
    expect(JSON.stringify(request)).toBe(JSON.stringify(BASE_REQUEST));
    expect("first_pass" in request).toBe(false);
  });

  it("Full Control builds the base request, byte for byte", () => {
    const request = buildPassTurnRequest("FullControl");
    expect(JSON.stringify(request)).toBe(JSON.stringify(BASE_REQUEST));
    expect("first_pass" in request).toBe(false);
  });

  it("Auto-pass builds the base request, byte for byte", () => {
    const request = buildPassTurnRequest("AutoPass");
    expect(JSON.stringify(request)).toBe(JSON.stringify(BASE_REQUEST));
    expect("first_pass" in request).toBe(false);
  });

  it("Fewer stops asks the engine to hold the first window for a response", () => {
    expect(buildPassTurnRequest("SkipLowUseWindows")).toEqual({
      ...BASE_REQUEST,
      first_pass: "UnlessResponse",
    });
  });

  it("reads the saved mode through the one preference, for each mode", async () => {
    const modes: PriorityPassingMode[] = ["Standard", "FullControl", "SkipLowUseWindows", "AutoPass"];
    for (const mode of modes) {
      vi.mocked(dispatchAction).mockClear();
      usePreferencesStore.setState({ priorityPassingMode: mode });
      await dispatchPassTurn();
      const sent = mode === "SkipLowUseWindows" ? vi.mocked(dispatchActionWhile) : vi.mocked(dispatchAction);
      expect(sent.mock.lastCall?.[0]).toEqual(
        { type: "SetAutoPass", data: { mode: buildPassTurnRequest(mode) } },
      );
    }
  });
});
