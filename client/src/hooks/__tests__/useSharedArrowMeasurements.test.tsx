import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ArcObstacle } from "../../components/targeting/arcPath.ts";
import {
  SharedArrowMeasurementsProvider,
  useArrowMeasurements,
} from "../useSharedArrowMeasurements.tsx";

describe("useArrowMeasurements", () => {
  let frames: Map<number, FrameRequestCallback>;
  let nextFrameId: number;

  function flushFrames(count: number) {
    for (let index = 0; index < count; index++) {
      const pending = [...frames.entries()];
      frames.clear();
      for (const [, callback] of pending) callback(performance.now());
    }
  }

  beforeEach(() => {
    frames = new Map();
    nextFrameId = 1;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      const id = nextFrameId;
      nextFrameId += 1;
      frames.set(id, callback);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      frames.delete(id);
    });
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      unobserve() {}
      disconnect() {}
    });
  });

  afterEach(() => {
    cleanup();
    document.body.innerHTML = "";
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  /** One card on the board; returns how often its rect was read. */
  function mountCard(): { reads: () => number } {
    const card = document.createElement("div");
    card.setAttribute("data-permanent-card", "7");
    let reads = 0;
    card.getBoundingClientRect = () => {
      reads += 1;
      return new DOMRect(100, 100, 60, 84);
    };
    document.body.append(card);
    return { reads: () => reads };
  }

  function Probe({ seen }: { seen: (obstacles: readonly ArcObstacle[]) => void }) {
    seen(useArrowMeasurements(true).obstacles);
    return null;
  }

  function readsWith(overlays: number, shared: boolean): { reads: number; last: (readonly ArcObstacle[])[] } {
    const card = mountCard();
    const last: (readonly ArcObstacle[])[] = [];
    const probes = Array.from({ length: overlays }, (_, index) => (
      <Probe key={index} seen={(obstacles) => { last[index] = obstacles; }} />
    ));
    render(shared ? <SharedArrowMeasurementsProvider>{probes}</SharedArrowMeasurementsProvider> : <>{probes}</>);
    act(() => flushFrames(8));
    const reads = card.reads();
    cleanup();
    document.body.innerHTML = "";
    return { reads, last };
  }

  it("measures the board once for two overlays under the provider", () => {
    const one = readsWith(1, true);
    const two = readsWith(2, true);
    const separate = readsWith(2, false);

    expect(two.last[0].length).toBe(1);
    expect(two.last[0]).toBe(two.last[1]);
    expect(two.reads).toBe(one.reads);
    expect(separate.reads).toBeGreaterThan(two.reads);
  });

  it("stops measuring when no overlay under the provider has arrows", () => {
    const card = mountCard();
    function Idle() {
      useArrowMeasurements(false);
      return null;
    }
    render(<SharedArrowMeasurementsProvider><Idle /><Idle /></SharedArrowMeasurementsProvider>);
    act(() => flushFrames(8));

    expect(card.reads()).toBe(0);
  });
});
