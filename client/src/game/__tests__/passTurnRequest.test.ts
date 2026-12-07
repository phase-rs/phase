import { afterEach, describe, expect, it, vi } from "vitest";

import type { PriorityPassingMode } from "../../adapter/types";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { dispatchAction } from "../dispatch";
import { buildPassTurnRequest, dispatchPassTurn } from "../passTurnRequest";

// The request every mode sent before the reaction-aware Pass turn existed.
const BASE_REQUEST = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } as const;

vi.mock("../dispatch", () => ({ dispatchAction: vi.fn() }));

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
      expect(vi.mocked(dispatchAction).mock.lastCall).toEqual([
        { type: "SetAutoPass", data: { mode: buildPassTurnRequest(mode) } },
      ]);
    }
  });

  it("does not send the request until the engine has taken the mode", async () => {
    vi.mocked(dispatchAction).mockClear();
    let applied: () => void = () => {};
    vi.mocked(dispatchAction).mockImplementationOnce(() => new Promise<void>((resolve) => { applied = resolve; }));
    usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });

    const sent = dispatchPassTurn();
    await Promise.resolve();
    expect(vi.mocked(dispatchAction).mock.calls).toEqual([
      [{ type: "SetPriorityPassingMode", data: { mode: "SkipLowUseWindows" } }],
    ]);

    applied();
    await sent;
    expect(vi.mocked(dispatchAction)).toHaveBeenCalledTimes(2);
  });
});
