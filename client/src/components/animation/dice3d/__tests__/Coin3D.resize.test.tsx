import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

interface RecordingRendererInstance {
  domElement: HTMLCanvasElement;
  disposed: boolean;
  sizes: Array<[number, number]>;
  painted: boolean;
}

// The real component with WebGL stubbed: construction and `setSize` are
// recorded, so a resize that rebuilt the renderer is visible as a second
// instance and a replayed landing as a second `onSettle`.
const harness = vi.hoisted(() => ({ renderers: [] as RecordingRendererInstance[] }));

vi.mock("three", async (importOriginal) => {
  const actual = await importOriginal<typeof import("three")>();
  class RecordingRenderer {
    domElement = document.createElement("canvas");
    disposed = false;
    sizes: Array<[number, number]> = [];
    constructor() {
      harness.renderers.push(this);
    }
    setSize(width: number, height: number) {
      this.sizes.push([width, height]);
      this.painted = false;
    }
    setPixelRatio() {}
    /** Whether the drawing buffer holds a picture; a resize clears it. */
    painted = false;
    render() {
      if (this.disposed) throw new Error("rendered a disposed coin");
      this.painted = true;
    }
    dispose() {
      this.disposed = true;
    }
  }
  return { ...actual, WebGLRenderer: RecordingRenderer };
});

import { Coin3D } from "../Coin3D.tsx";

const TOTAL_MS = 1500;
const FRAME_MS = 16;

/** A permissive 2D context: the face textures draw into it without a real canvas. */
const stubContext: unknown = new Proxy(function () {}, {
  get: () => stubContext,
  apply: () => stubContext,
});

beforeEach(() => {
  harness.renderers.length = 0;
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(stubContext as never);
  vi.useFakeTimers({
    toFake: ["requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("Coin3D resize", () => {
  it("resizes a landed flip in place without restarting or replaying it", () => {
    const onSettle = vi.fn();
    const { rerender } = render(<Coin3D face="heads" size={132} onSettle={onSettle} />);

    act(() => vi.advanceTimersByTime(TOTAL_MS + FRAME_MS));
    expect(onSettle).toHaveBeenCalledTimes(1);
    expect(harness.renderers).toHaveLength(1);
    const renderer = harness.renderers[0];

    rerender(<Coin3D face="heads" size={80} onSettle={onSettle} />);

    // The same renderer, resized, and the coin stays landed.
    expect(harness.renderers).toHaveLength(1);
    expect(renderer.disposed).toBe(false);
    expect(renderer.domElement.parentElement).not.toBeNull();
    expect(renderer.sizes[renderer.sizes.length - 1]).toEqual([80, 80]);
    // No further frame is coming, so the resize itself repaints the coin.
    expect(renderer.painted).toBe(true);

    act(() => vi.advanceTimersByTime(TOTAL_MS * 2));
    expect(onSettle).toHaveBeenCalledTimes(1);
  });

  it("resizes a flip in the air without restarting its clock", () => {
    const onSettle = vi.fn();
    const { rerender } = render(<Coin3D face="tails" size={132} onSettle={onSettle} />);

    act(() => vi.advanceTimersByTime(500));
    rerender(<Coin3D face="tails" size={80} onSettle={onSettle} />);

    expect(harness.renderers).toHaveLength(1);
    expect(onSettle).not.toHaveBeenCalled();

    // Past the original start's landing, so a restarted flip (settling at
    // 500 + 1500) would still be mid-flight here.
    act(() => vi.advanceTimersByTime(TOTAL_MS));
    expect(onSettle).toHaveBeenCalledTimes(1);
    expect(harness.renderers).toHaveLength(1);
  });
});
