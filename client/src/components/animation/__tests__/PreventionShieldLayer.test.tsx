import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { PREVENTION_SHIELD_MS, usePreventionCues } from "../../../animation/preventionCues.ts";
import * as slams from "../CardSlamAnimation.tsx";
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
    const { container } = render(<PreventionShieldLayer />);
    act(() => usePreventionCues.getState().show({ at: { x: 10, y: 10 }, underBar: false, amount: 3, froms: [], size: 60, speed: 1, waitMs: 0 }));
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(container.querySelector("[data-prevention-shield] [data-prevention-strike]")).not.toBeNull();

    act(() => vi.advanceTimersByTime(PREVENTION_SHIELD_MS));
    expect(screen.queryByText("3")).not.toBeInTheDocument();
  });

  it("keeps a waiting shield invisible until its turn and removes it after its own time", () => {
    const { container } = render(<PreventionShieldLayer />);
    const waitMs = PREVENTION_SHIELD_MS * 0.8;
    act(() => usePreventionCues.getState().show({ at: { x: 10, y: 10 }, underBar: false, amount: 2, froms: [], size: 60, speed: 1, waitMs }));
    const shield = () => container.querySelector<HTMLElement>("[data-prevention-shield]");
    expect(shield()!.style.opacity).toBe("0");

    act(() => vi.advanceTimersByTime(waitMs));
    expect(shield()).not.toBeNull();
    act(() => vi.advanceTimersByTime(PREVENTION_SHIELD_MS - 1));
    expect(shield()).not.toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(shield()).toBeNull();
  });

  it("stands lower with its drop than without one", () => {
    const { container } = render(<PreventionShieldLayer />);
    const topFor = (drop?: number) => {
      act(() => usePreventionCues.setState({
        cues: [{ id: 1, at: { x: 200, y: 200 }, underBar: false, amount: 3, froms: [], size: 60, speed: 1, waitMs: 0, ...(drop === undefined ? {} : { drop }) }],
      }));
      return parseFloat(container.querySelector<HTMLElement>("[data-prevention-shield]")!.style.top);
    };
    const without = topFor();
    const withDrop = topFor(24);

    expect(withDrop).toBeGreaterThan(without);
    expect(withDrop - without).toBeCloseTo(24);
  });

  it("hangs a player's shield under their plate, or above it at the bottom of the screen", () => {
    const { container } = render(<PreventionShieldLayer />);
    const boxAt = (y: number) => {
      act(() => usePreventionCues.setState({ cues: [{ id: y, at: { x: 200, y }, underBar: true, amount: 3, froms: [], size: 76, speed: 1, waitMs: 0 }] }));
      const { top, height } = container.querySelector<HTMLElement>("[data-prevention-shield]")!.style;
      return [parseFloat(top), parseFloat(top) + parseFloat(height)];
    };
    expect(boxAt(100)[0]).toBeGreaterThan(100);
    // The viewer's own bar sits on the screen's edge.
    const bar = window.innerHeight - 17;
    expect(boxAt(bar)[1]).toBeLessThan(bar);
  });

  it("follows the copy that swings for a card lifted out of a scrolling row", () => {
    const at = (left: number) => () => new DOMRect(left, 200, 80, 60);
    const card = document.createElement("div");
    card.setAttribute("data-permanent-card", "8");
    Object.defineProperty(card, "offsetWidth", { value: 80 });
    card.getBoundingClientRect = at(100);
    const copy = document.createElement("div");
    copy.getBoundingClientRect = at(300);
    document.body.append(card);
    const painted = vi.spyOn(slams, "paintedSwing").mockReturnValue(copy);
    try {
      const { container } = render(<PreventionShieldLayer />);
      act(() => usePreventionCues.getState().show({ at: { x: 140, y: 230 }, on: 8, underBar: false, amount: 3, froms: [], size: 60, speed: 1, waitMs: 0 }));
      expect(container.querySelector("[data-prevention-shield]")!.parentElement!.style.transform).toBe("translate(200px, 0px)");
      expect(painted).toHaveBeenCalledWith(card);
    } finally {
      painted.mockRestore();
      card.remove();
    }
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
      act(() => usePreventionCues.getState().show({ at: { x: 140, y: 230 }, on: 7, underBar: false, amount: 3, froms: [], size: 60, speed: 1, waitMs: 0 }));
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
