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

  it("stays on its card while the card swings, and where the card was last once it is gone", () => {
    const card = document.createElement("div");
    card.setAttribute("data-permanent-card", "7");
    Object.defineProperty(card, "offsetWidth", { value: 80 });
    let left = 100;
    card.getBoundingClientRect = () => new DOMRect(left, 200, 80, 60);
    document.body.append(card);
    try {
      const { container } = render(<PreventionShieldLayer />);
      act(() => usePreventionCues.getState().show({ at: { x: 140, y: 230 }, on: 7, underBar: false, amount: 3, froms: [], size: 60, speed: 1 }));
      const rider = () => container.querySelector("[data-prevention-shield]")!.parentElement!.style.transform;
      expect(rider()).toBe("translate(0px, 0px)");
      left = 60;
      act(() => vi.advanceTimersByTime(20));
      expect(rider()).toBe("translate(-40px, 0px)");
      card.remove();
      act(() => vi.advanceTimersByTime(20));
      expect(rider()).toBe("translate(-40px, 0px)");
    } finally {
      card.remove();
    }
  });
});
