import { act, cleanup, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Motion's tags render as plain elements that show the `animate` they were given, so the punch-in's keyframes can
// be read (happy-dom plays no animation). Each tag's component is made once: a new one per render would remount.
vi.mock("framer-motion", async () => {
  const react = await import("react");
  const components = new Map<string, unknown>();
  const motion = new Proxy({}, {
    get: (_target, tag: string) => {
      if (!components.has(tag)) {
        components.set(tag, react.forwardRef<HTMLElement, Record<string, unknown>>(
          ({ initial: _initial, animate, exit: _exit, transition: _transition, ...rest }, ref) =>
            react.createElement(tag, { ...rest, ref, "data-animate": JSON.stringify(animate) }),
        ));
      }
      return components.get(tag);
    },
  });
  return {
    motion,
    AnimatePresence: ({ children }: { children: ReactNode }) => react.createElement(react.Fragment, null, children),
    useReducedMotion: () => false,
  };
});

import { TurnBanner } from "../TurnBanner";
import { useUiStore } from "../../../stores/uiStore";
import { useGameStore } from "../../../stores/gameStore";
import { stubBannerTitleLayout, type TitleWidths } from "../../../test/helpers/bannerTitleLayout";

function showBanner(text: string): void {
  act(() => {
    useUiStore.setState({ showTurnBanner: true, turnBannerText: text, turnBannerNumber: 3, turnBannerIsYours: false });
  });
}

/** The scale the headline's punch-in starts from, then its peak and rest: `animate.scale` as the banner gave it. */
function punchInScales(text: string): number[] {
  const animate = JSON.parse(screen.getByText(text).getAttribute("data-animate")!) as { scale: number[] };
  return animate.scale;
}

describe("TurnBanner's headline punch-in", () => {
  let widths: TitleWidths;
  let layout: ReturnType<typeof stubBannerTitleLayout>;

  beforeEach(() => {
    useGameStore.setState({ waitingFor: null });
    useUiStore.setState({ diceRoll: null });
    // The board's 704px line (1024px wide, the log docked); the title's widths come per test.
    widths = { line: 704, oneLine: 300, longestRun: 120 };
    layout = stubBannerTitleLayout(widths);
  });

  afterEach(() => {
    cleanup();
    layout.restore();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    useUiStore.setState({ showTurnBanner: false, turnBannerText: "", turnBannerNumber: null, turnBannerIsYours: false });
  });

  it("starts a headline that has room for it at 1.6x", () => {
    render(<TurnBanner />);
    showBanner("JACE'S TURN");
    expect(punchInScales("JACE'S TURN")).toEqual([1.6, 0.95, 1]);
  });

  it("starts a headline that would outgrow the line at the scale that fits it", () => {
    widths.oneLine = 557;
    render(<TurnBanner />);
    showBanner("ELSPETH'S TURN");
    expect(punchInScales("ELSPETH'S TURN")).toEqual([1.26, 0.95, 1]);
  });

  it("keeps a headline that fills its line from growing at all", () => {
    widths.oneLine = 704;
    render(<TurnBanner />);
    showBanner("ELSPETH'S TURN");
    expect(punchInScales("ELSPETH'S TURN")).toEqual([1, 0.95, 1]);
  });

  it("enters a turn that replaces a banner still on screen afresh, from the scale measured for its own text", () => {
    render(<TurnBanner />);
    showBanner("JACE'S TURN");
    const first = screen.getByText("JACE'S TURN");
    expect(punchInScales("JACE'S TURN")[0]).toBe(1.6);

    widths.oneLine = 557;
    showBanner("ELSPETH'S TURN");
    const second = screen.getByText("ELSPETH'S TURN");
    // A new element replays the fade as well as the scale; the same one would replay only the scale.
    expect(second).not.toBe(first);
    expect(punchInScales("ELSPETH'S TURN")[0]).toBe(1.26);
  });
});
