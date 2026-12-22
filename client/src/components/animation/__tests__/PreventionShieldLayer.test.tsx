import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { PREVENTION_SHIELD_MS, usePreventionCues } from "../../../animation/preventionCues.ts";
import { PreventionShieldLayer } from "../PreventionShieldLayer.tsx";

beforeEach(() => {
  vi.useFakeTimers();
  usePreventionCues.setState({ cues: [] });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("PreventionShieldLayer", () => {
  it("shows the amount prevented and then takes the shield away", () => {
    render(<PreventionShieldLayer />);
    act(() => usePreventionCues.getState().show({ at: { x: 10, y: 10 }, underBar: false, amount: 3, froms: [], size: 60, speed: 1 }));
    expect(screen.getByText("3")).toBeInTheDocument();

    act(() => vi.advanceTimersByTime(PREVENTION_SHIELD_MS));
    expect(screen.queryByText("3")).not.toBeInTheDocument();
  });
});
