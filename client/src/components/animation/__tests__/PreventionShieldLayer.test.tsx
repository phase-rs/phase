import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import type { TargetRef } from "../../../adapter/types.ts";
import { PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS, usePreventionCues } from "../../../animation/preventionCues.ts";
import { showPreventionShield } from "../../../animation/choreography/preventionShield.ts";
import type { ClassicPresenter } from "../../../animation/presenters/types.ts";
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
    act(() => usePreventionCues.getState().show({
      target: { Player: 1 }, holdMs: PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE,
      at: { x: 10, y: 10 }, underBar: false, amount: 3, froms: [], size: 60, speed: 1,
    }));
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(container.querySelector("[data-prevention-shield] [data-prevention-strike]")).not.toBeNull();

    act(() => vi.advanceTimersByTime(PREVENTION_SHIELD_MS));
    expect(screen.queryByText("3")).not.toBeInTheDocument();
  });

  it("keeps a waiting shield invisible until its turn, replaces the first when it stamps, and removes it after its own time", () => {
    const { container } = render(<PreventionShieldLayer />);
    const target: TargetRef = { Player: 1 };
    const holdMs = PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE;
    const show = (amount: number) => usePreventionCues.getState().show({
      target, holdMs, at: { x: 10, y: 10 }, underBar: false, amount, froms: [], size: 60, speed: 1,
    });
    const cues = () => usePreventionCues.getState().cues;
    const shields = () => [...container.querySelectorAll<HTMLElement>("[data-prevention-shield]")];

    act(() => { show(2); show(3); });
    expect(cues().map(({ amount, waitMs }) => [amount, waitMs])).toEqual([[2, 0], [3, holdMs]]);
    const [first, second] = cues();
    expect(second!.stampsAt).toBe(first!.stampsAt + holdMs);
    expect(second!.stampsAt).toBeGreaterThan(performance.now());
    expect(screen.getByText("2")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(shields()[1]!.style.opacity).toBe("0");
    expect(shields().map((shield) => shield.style.visibility)).toEqual(["visible", "hidden"]);

    act(() => vi.advanceTimersByTime(holdMs - 1));
    expect(screen.getByText("2")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(second!.stampsAt).toBeGreaterThan(performance.now());

    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByText("2")).not.toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(shields()[0]!.style.visibility).toBe("visible");
    expect(cues().map(({ id }) => id)).toEqual([second!.id]);
    expect(second!.stampsAt).toBeLessThanOrEqual(performance.now());

    act(() => vi.advanceTimersByTime(PREVENTION_SHIELD_MS - 1));
    expect(screen.getByText("3")).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByText("3")).not.toBeInTheDocument();
  });

  it("does not make two targets wait for each other or take each other's shield away", () => {
    const { container } = render(<PreventionShieldLayer />);
    const holdMs = PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE;
    const show = (target: TargetRef, amount: number) => usePreventionCues.getState().show({
      target, holdMs, at: { x: 10, y: 10 }, underBar: "Player" in target, amount, froms: [], size: 60, speed: 1,
    });
    act(() => { show({ Player: 1 }, 2); show({ Player: 0 }, 3); });
    const shown = usePreventionCues.getState().cues;
    expect(shown.map(({ amount, waitMs }) => [amount, waitMs])).toEqual([[2, 0], [3, 0]]);
    expect(shown[1]!.stampsAt).toBe(shown[0]!.stampsAt);
    expect(container.querySelectorAll("[data-prevention-shield]")).toHaveLength(2);

    // Both shields stamp, and neither takes the other away.
    act(() => vi.advanceTimersByTime(1));
    expect(usePreventionCues.getState().cues.map(({ amount }) => amount)).toEqual([2, 3]);
    expect(container.querySelectorAll("[data-prevention-shield]")).toHaveLength(2);
  });

  it("glides aside when the next hit's shield comes", async () => {
    vi.useRealTimers();
    const { container } = render(<PreventionShieldLayer />);
    const show = (amount: number, hit: number) => act(() => usePreventionCues.getState().show({
      target: { Player: 1 }, hit, holdMs: PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE,
      at: { x: 200, y: 200 }, underBar: true, amount, froms: [], size: 76, sideBySide: true, speed: 1,
    }));
    const xOf = (index: number) => {
      const { transform } = container.querySelectorAll<HTMLElement>("[data-prevention-shield]")[index]!.style;
      return parseFloat(/translateX\((-?[\d.]+)px\)/.exec(transform)?.[1] ?? "0");
    };
    show(1, 1);
    await new Promise((done) => setTimeout(done, 40));
    show(4, 2);
    // The new shield stands on its own side from the start; the one before it sets off from the middle.
    expect([xOf(0), xOf(1)]).toEqual([0, 38]);
    const seen: number[] = [];
    await vi.waitFor(() => {
      seen.push(xOf(0));
      expect(seen.at(-1)).toBe(-38);
    }, { timeout: 1000, interval: 8 });
    expect(seen.some((x) => x < 0 && x > -38)).toBe(true);
    expect(seen).toEqual([...seen].sort((a, b) => b - a));
  });

  // Card and power/toughness boxes as the browser drew them on a phone held sideways, a phone held upright and a desktop.
  it.each([
    { width: 61.47, height: 88.89, ptTop: 78.66 },
    { width: 103.28, height: 144.61, ptTop: 129.14 },
    { width: 107.14, height: 150, ptTop: 134.41 },
  ])("keeps clear of the power and toughness of a $width px card, also while it stamps", ({ width, height, ptTop }) => {
    const { container } = render(<PreventionShieldLayer />);
    const card = new DOMRect(300, 100, width, height);
    act(() => showPreventionShield({
      pace: 1, reduceMotion: false,
      classic: {
        damageTargetPosition: () => ({ x: card.x + width / 2, y: card.y + height / 2 }),
        objectRect: () => card,
      } as unknown as ClassicPresenter,
    }, { Object: 5 }, { prevented: [2] }));
    const { top, height: tall, transformOrigin } = container.querySelector<HTMLElement>("[data-prevention-shield]")!.style;
    expect(parseFloat(top) + parseFloat(tall)).toBeLessThanOrEqual(card.y + ptTop);
    expect(usePreventionCues.getState().cues[0]!.sideBySide).toBe(width >= 80);
    // Its lower edge is the point it grows from.
    expect(transformOrigin).toMatch(/^50% 100%/);
  });

  it("stands lower with its drop than without one", () => {
    const { container } = render(<PreventionShieldLayer />);
    const topFor = (drop?: number) => {
      act(() => usePreventionCues.setState({
        cues: [{
          id: 1, target: { Player: 1 }, holdMs: PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE,
          at: { x: 200, y: 200 }, underBar: false, amount: 3, froms: [], size: 60, speed: 1,
          waitMs: 0, stampsAt: performance.now(), ...(drop === undefined ? {} : { drop }),
        }],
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
      act(() => usePreventionCues.setState({
        cues: [{
          id: y, target: { Player: 1 }, holdMs: PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE,
          at: { x: 200, y }, underBar: true, amount: 3, froms: [], size: 76, speed: 1,
          waitMs: 0, stampsAt: performance.now(),
        }],
      }));
      const { top, height } = container.querySelector<HTMLElement>("[data-prevention-shield]")!.style;
      return [parseFloat(top), parseFloat(top) + parseFloat(height)];
    };
    expect(boxAt(100)[0]).toBeGreaterThan(100);
    // The viewer's own bar sits on the screen's edge.
    const bar = window.innerHeight - 17;
    expect(boxAt(bar)[1]).toBeLessThan(bar);
  });

  it.each([[20, 0], [500, 424], [1010, 848]])("keeps a player's two shields on the screen: plate at %i px", (x, left) => {
    vi.stubGlobal("innerWidth", 1000);
    try {
      const { container } = render(<PreventionShieldLayer />);
      act(() => {
        for (const hit of [1, 2]) usePreventionCues.getState().show({
          target: { Player: 1 }, hit, holdMs: PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE,
          at: { x, y: 200 }, underBar: true, amount: hit, froms: [], size: 76, sideBySide: true, speed: 1,
        });
      });
      const second = container.querySelectorAll<HTMLElement>("[data-prevention-shield]")[1]!.style;
      const shift = parseFloat(/translateX\((-?[\d.]+)px\)/.exec(second.transform)?.[1] ?? "0");
      expect(parseFloat(second.left) + shift).toBe(left + 76);
    } finally {
      vi.unstubAllGlobals();
    }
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
      act(() => usePreventionCues.getState().show({
        target: { Object: 8 }, holdMs: PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE,
        at: { x: 140, y: 230 }, on: 8, underBar: false, amount: 3, froms: [], size: 60, speed: 1,
      }));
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
      act(() => usePreventionCues.getState().show({
        target: { Object: 7 }, holdMs: PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE,
        at: { x: 140, y: 230 }, on: 7, underBar: false, amount: 3, froms: [], size: 60, speed: 1,
      }));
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
