import { act, cleanup, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { useRowGlide } from "../useRowGlide.ts";

// Where the row's own frame rests in the viewport, and how wide it is: it moves as the row
// grows or shrinks around its centre.
let frameLeft = 0;
let frameWidth = 40;
// Resting left edges by glide key.
let itemLefts: Record<string, number> = {};
// The glide keys rendered this pass.
let keys: string[] = [];
// The turn-owner label's text.
let whoName = "Alice";

function Row() {
  const frame = useRef<HTMLDivElement>(null);
  useGameStore((s) => s.gameState);
  useRowGlide(frame);
  return (
    <div ref={frame} data-testid="frame">
      <span className="two-mains-fade" />
      <span data-glide="who" className="two-mains-who">{whoName}</span>
      {keys.map((key) => <span key={key} data-glide={key} />)}
    </div>
  );
}

// Size-change callbacks of the observers the hook has made.
const observed: (() => void)[] = [];
const animate = vi.fn((_frames: Keyframe[], _timing: KeyframeAnimationOptions) => ({}) as Animation);
const cancel = vi.fn();
const EASE = "cubic-bezier(0.4, 0, 0.2, 1)";

/** Moves the game on to `steps` begun steps. */
function step(steps: number, turn = 3) {
  act(() => useGameStore.setState({
    gameState: buildGameState({ turn_number: turn, steps_started_this_turn: { Upkeep: steps } }),
  }));
}

describe("useRowGlide", () => {
  beforeEach(() => {
    frameLeft = 0;
    frameWidth = 40;
    itemLefts = {};
    keys = ["tileA", "tileB"];
    whoName = "Alice";
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const key = this.dataset.glide ?? "";
      const frame = this.dataset.testid === "frame";
      const left = frame ? frameLeft : itemLefts[key] ?? 0;
      const width = frame ? frameWidth : 40;
      return { left, right: left + width, width, height: 20, top: 0, bottom: 20, x: left, y: 0, toJSON: () => ({}) };
    });
    // No zoom: a CSS px is a viewport px.
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.dataset.testid === "frame" ? frameWidth : 40;
    });
    Object.assign(HTMLElement.prototype, { animate, getAnimations: () => [{ cancel }] });
    useAnimationStore.setState({ pace: null });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    step(1);
    observed.length = 0;
    vi.stubGlobal("ResizeObserver", class {
      constructor(callback: () => void) { observed.push(callback); }
      observe() {}
      disconnect() {}
    });
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    Reflect.deleteProperty(HTMLElement.prototype, "animate");
    Reflect.deleteProperty(HTMLElement.prototype, "getAnimations");
    animate.mockClear();
    cancel.mockClear();
  });

  it("glides the whole row from where it stood when its size moves it, never jumps", () => {
    render(<Row />);
    animate.mockClear();
    frameLeft = -50;
    act(() => observed.at(-1)!());
    const rowGlide = animate.mock.calls.find(([frames]) => frames[0].translate === "50px 0");
    expect(rowGlide?.[0]).toEqual([{ translate: "50px 0" }, { translate: "0px 0" }]);
    expect(rowGlide?.[1]).toEqual({ duration: 320, easing: EASE });
  });

  it("moves the row at once at animation speed 0", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    render(<Row />);
    animate.mockClear();
    frameLeft = -50;
    act(() => observed.at(-1)!());
    expect(animate).not.toHaveBeenCalled();
  });

  it("slides a tile that has moved from where it was drawn to where it rests", () => {
    itemLefts = { tileA: 10, tileB: 60 };
    render(<Row />);
    animate.mockClear();
    itemLefts = { tileA: 10, tileB: 100 };
    step(2);
    const slide = animate.mock.calls.find(([frames]) => frames[0].translate === "-40px 0");
    expect(slide?.[0]).toEqual([{ translate: "-40px 0" }, { translate: "0 0" }]);
    expect(slide?.[1]).toEqual({ duration: 320, easing: EASE });
  });

  it("snaps the row, its items and the turn-owner label at animation speed 0", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    itemLefts = { tileA: 10, tileB: 60 };
    render(<Row />);
    animate.mockClear();
    keys = ["tileA", "tileB", "tileC"];
    itemLefts = { tileA: 10, tileB: 100, tileC: 150 };
    whoName = "Bob";
    step(2);
    frameLeft = -50;
    act(() => observed.at(-1)!());
    expect(animate).not.toHaveBeenCalled();
  });

  it("slides new items in from the side, staggered nearest-first", () => {
    render(<Row />);
    animate.mockClear();
    keys = ["farR", "near", "farL"];
    itemLefts = { near: 30, farL: -70, farR: 100 };
    step(2);
    const enters = animate.mock.calls.filter(([frames]) => frames[0].opacity === 0 && "translate" in frames[0]);
    expect(enters.map(([frames, timing]) => ({
      from: frames[0].translate,
      to: frames[1].translate,
      delay: timing.delay,
      duration: timing.duration,
      easing: timing.easing,
      fill: timing.fill,
    }))).toEqual([
      { from: "-7px 0", to: "0 0", delay: 224, duration: 200, easing: EASE, fill: "backwards" },
      { from: "7px 0", to: "0 0", delay: 249, duration: 200, easing: EASE, fill: "backwards" },
      { from: "-7px 0", to: "0 0", delay: 274, duration: 200, easing: EASE, fill: "backwards" },
    ]);
  });

  it("opens the band with a growing row at once, and closes it with a shrinking one", () => {
    render(<Row />);
    animate.mockClear();
    frameWidth = 140;
    act(() => observed.at(-1)!());
    expect(animate.mock.calls.some(([frames]) => "clipPath" in frames[0])).toBe(false);
    frameWidth = 60;
    act(() => observed.at(-1)!());
    const close = animate.mock.calls.find(([frames]) => "clipPath" in frames[0]);
    expect(close?.[0]).toEqual([
      { clipPath: "inset(0 400px 0 480px round 12px 12px 0 0)" },
      { clipPath: "inset(0 480px 0 480px round 12px 12px 0 0)" },
    ]);
    expect(close?.[1]).toEqual({ duration: 320, easing: EASE });
  });

  it("fades the turn-owner label in when its text changes", () => {
    render(<Row />);
    animate.mockClear();
    whoName = "Bob";
    step(2);
    const fade = animate.mock.calls.find(([frames]) => frames[0].opacity === 0 && !("translate" in frames[0]));
    expect(fade?.[0]).toEqual([{ opacity: 0 }, { opacity: 1 }]);
    expect(fade?.[1]).toEqual({ duration: 150, easing: EASE });
  });

  it("snaps with reduced motion", () => {
    vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
      matches: query.includes("reduced-motion"),
      media: query,
      addEventListener: () => {},
      removeEventListener: () => {},
    }) as unknown as MediaQueryList);
    itemLefts = { tileA: 10, tileB: 60 };
    render(<Row />);
    itemLefts = { tileA: 10, tileB: 100 };
    step(2);
    expect(animate).not.toHaveBeenCalled();
  });

  it("snaps when the game goes back, as an undo or a load does", () => {
    itemLefts = { tileA: 10, tileB: 60 };
    render(<Row />);
    itemLefts = { tileA: 10, tileB: 100 };
    step(5);
    animate.mockClear();
    itemLefts = { tileA: 10, tileB: 60 };
    step(2);
    expect(animate).not.toHaveBeenCalled();
    step(1, 9);
    expect(animate).not.toHaveBeenCalled();
  });
});
