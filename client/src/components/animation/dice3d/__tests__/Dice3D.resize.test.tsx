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
      if (this.disposed) throw new Error("rendered a disposed die");
      this.painted = true;
    }
    dispose() {
      this.disposed = true;
    }
  }
  return { ...actual, WebGLRenderer: RecordingRenderer };
});

import { Dice3D } from "../Dice3D.tsx";

const TOTAL_MS = 1600; // Dice3D's base roll duration at speed 1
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

describe("Dice3D resize", () => {
  it("sizes the canvas once at mount, without a redundant resize", () => {
    render(<Dice3D sides={20} result={7} size={132} />);

    expect(harness.renderers).toHaveLength(1);
    expect(harness.renderers[0].sizes).toEqual([[132, 132]]);
  });

  it("resizes a landed die in place without restarting or replaying its throw", () => {
    const onSettle = vi.fn();
    const { rerender } = render(<Dice3D sides={20} result={7} size={132} onSettle={onSettle} />);

    act(() => vi.advanceTimersByTime(TOTAL_MS + FRAME_MS));
    expect(onSettle).toHaveBeenCalledTimes(1);
    expect(harness.renderers).toHaveLength(1);
    const renderer = harness.renderers[0];

    rerender(<Dice3D sides={20} result={7} size={80} onSettle={onSettle} />);

    // The same renderer, resized, and the die stays landed.
    expect(harness.renderers).toHaveLength(1);
    expect(renderer.disposed).toBe(false);
    expect(renderer.domElement.parentElement).not.toBeNull();
    expect(renderer.sizes[renderer.sizes.length - 1]).toEqual([80, 80]);
    // No further frame is coming, so the resize itself repaints the die.
    expect(renderer.painted).toBe(true);

    act(() => vi.advanceTimersByTime(TOTAL_MS * 2));
    expect(onSettle).toHaveBeenCalledTimes(1);
  });

  it("resizes a die in the air without restarting its clock", () => {
    const onSettle = vi.fn();
    const { rerender } = render(<Dice3D sides={20} result={7} size={132} onSettle={onSettle} />);

    act(() => vi.advanceTimersByTime(500));
    rerender(<Dice3D sides={20} result={7} size={80} onSettle={onSettle} />);

    expect(harness.renderers).toHaveLength(1);
    expect(onSettle).not.toHaveBeenCalled();

    // Past the original start's landing, so a restarted throw (settling at
    // 500 + 1500) would still be mid-flight here.
    act(() => vi.advanceTimersByTime(TOTAL_MS));
    expect(onSettle).toHaveBeenCalledTimes(1);
    expect(harness.renderers).toHaveLength(1);
  });
});
