import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePhonePilesReserve } from "../usePhonePilesReserve.ts";

const RESERVE = "--phone-piles-reserve";

function Harness({ supportFirst = false }: { supportFirst?: boolean }) {
  usePhonePilesReserve();
  const support = <div data-flex-zone="support-col"><span /></div>;
  return (
    <div>
      <div data-flex-zone="playerPiles">
        <div data-testid="cluster" />
      </div>
      <div>
        {supportFirst ? support : null}
        <div data-flex-zone="lands-col" data-testid="lands" />
        {supportFirst ? null : support}
      </div>
    </div>
  );
}

function rect(left: number, right: number, top = 0, bottom = 100): DOMRect {
  return { left, right, top, bottom, width: right - left, height: bottom - top, x: left, y: top, toJSON: () => ({}) };
}

interface Arrangement {
  phone?: boolean;
  clusterRight?: number;
  landsLeft?: number;
  clusterTop?: number;
  supportFirst?: boolean;
}

/** A phone held upright, or not; the cluster of piles reaches `clusterRight`, the lands lane starts at `landsLeft`. */
function arrange({ phone = true, clusterRight = 142, landsLeft = 2, clusterTop = 50, supportFirst = false }: Arrangement = {}) {
  let matches = phone;
  const listeners: Array<() => void> = [];
  vi.stubGlobal("matchMedia", (query: string) => ({
    get matches() { return matches; },
    media: query,
    addEventListener: (_: string, listener: () => void) => listeners.push(listener),
    removeEventListener: () => {},
  }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} unobserve() {} });
  // The measure waits for the next frame, after layout: run it when the boxes are in place.
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => frames.push(callback));
  vi.stubGlobal("cancelAnimationFrame", () => {});
  const nextFrame = () => act(() => { for (const frame of frames.splice(0)) frame(0); });
  const { getByTestId } = render(<Harness supportFirst={supportFirst} />);
  vi.spyOn(getByTestId("cluster"), "getBoundingClientRect").mockReturnValue(rect(4, clusterRight, clusterTop, clusterTop + 50));
  vi.spyOn(getByTestId("lands"), "getBoundingClientRect").mockReturnValue(rect(landsLeft, 300));
  nextFrame();
  return {
    nextFrame,
    turn(upright: boolean) {
      matches = upright;
      act(() => { for (const listener of listeners) listener(); });
      nextFrame();
    },
  };
}

const reserve = () => document.documentElement.style.getPropertyValue(RESERVE);

describe("usePhonePilesReserve", () => {
  beforeEach(() => { document.documentElement.style.removeProperty(RESERVE); });
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("publishes how far the piles reach into the lands lane, with a gap, on a phone held upright", () => {
    arrange();
    expect(reserve()).toBe("146px");
  });

  it("publishes nothing where the screen is not a phone held upright", () => {
    arrange({ phone: false });
    expect(reserve()).toBe("");
  });

  it("publishes nothing when the support lane comes before the lands lane", () => {
    arrange({ supportFirst: true });
    expect(reserve()).toBe("");
  });

  it("publishes nothing when the piles are not level with the lands lane", () => {
    arrange({ clusterTop: 200 });
    expect(reserve()).toBe("");
  });

  it("never takes more than 45% of the screen's width", () => {
    arrange({ clusterRight: 5000 });
    expect(reserve()).toBe(`${Math.round(window.innerWidth * 0.45)}px`);
  });

  it("follows the phone as it is turned", () => {
    const board = arrange({ clusterRight: 60, landsLeft: 0 });
    expect(reserve()).toBe("66px");
    board.turn(false);
    expect(reserve()).toBe("");
    board.turn(true);
    expect(reserve()).toBe("66px");
  });

  it("removes what it published when the board unmounts", () => {
    arrange({ clusterRight: 60, landsLeft: 0 });
    expect(reserve()).toBe("66px");
    cleanup();
    expect(reserve()).toBe("");
  });
});
