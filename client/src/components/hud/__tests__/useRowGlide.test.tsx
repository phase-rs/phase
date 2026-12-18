import { act, cleanup, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { useRowGlide } from "../useRowGlide.ts";

// The layout the test stands in for: where the current step's button is.
let currentLeft = 100;
// Where the underline is drawn right now (mid-movement it is between steps).
let drawnLeft = 100;
// Where the row's own frame rests in the viewport: it moves as the row grows around its centre.
let frameLeft = 0;
// Resting left edges by glide key (or combat child title, once cloned).
let itemLefts: Record<string, number> = {};
// Widths by glide key; 40 unless set.
let itemWidths: Record<string, number> = {};
// The combat steps rendered this pass.
let combatSteps: string[] = [];
// The turn-owner label's text.
let whoName = "Alice";

function Row() {
  const frame = useRef<HTMLDivElement>(null);
  const underline = useRef<HTMLSpanElement>(null);
  useGameStore((s) => s.gameState);
  useRowGlide(frame, underline);
  return (
    <div ref={frame} data-testid="frame">
      <span data-glide="step" data-phase-current="true" />
      <span data-glide="who" className="two-mains-who">{whoName}</span>
      {combatSteps.length > 0 && (
        <div data-testid="two-mains-combat">
          {combatSteps.map((key) => <span key={key} data-glide={key} title={key} />)}
        </div>
      )}
      <span ref={underline} data-testid="underline" />
    </div>
  );
}

// Size-change callbacks of the observers the hook has made.
const observed: (() => void)[] = [];
const animate = vi.fn((_frames: Keyframe[], _timing: KeyframeAnimationOptions) => ({}) as Animation);
const cancel = vi.fn();
const EASE = "cubic-bezier(0.4, 0, 0.2, 1)";

/** Moves the game on by `steps` begun steps and the current step to `left`. */
function step(left: number, steps: number, turn = 3) {
  currentLeft = left;
  act(() => useGameStore.setState({
    gameState: buildGameState({ turn_number: turn, steps_started_this_turn: { Upkeep: steps } }),
  }));
}

/** The underline's animations since the last clear. */
const glides = () => animate.mock.calls.filter(([frames]) => "transform" in frames[0]);

describe("useRowGlide", () => {
  beforeEach(() => {
    currentLeft = drawnLeft = 100;
    frameLeft = 0;
    itemLefts = {};
    itemWidths = {};
    combatSteps = [];
    whoName = "Alice";
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const key = this.dataset.glide ?? this.getAttribute("title") ?? "";
      const left = this.dataset.testid === "underline"
        ? drawnLeft
        : this.dataset.testid === "frame"
          ? frameLeft
          : key in itemLefts
            ? itemLefts[key]
            : this.dataset.glide
              ? currentLeft
              : 0;
      const width = itemWidths[key] ?? 40;
      return { left, right: left + width, width, height: 20, top: 0, bottom: 20, x: left, y: 0, toJSON: () => ({}) };
    });
    // No zoom: a CSS px is a viewport px.
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(40);
    Object.assign(HTMLElement.prototype, { animate, getAnimations: () => [{ cancel }] });
    useAnimationStore.setState({ pace: null });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    step(100, 1);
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

  it("glides once to wherever a run of steps ends", () => {
    render(<Row />);
    animate.mockClear();
    step(400, 5);
    expect(glides()).toHaveLength(1);
    expect(glides()[0][0].at(-1)).toEqual({ transform: "translateX(400px) scaleX(40)" });
    expect(glides()[0][1]).toEqual({ duration: 250, easing: EASE });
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

  it("starts an interrupting movement from where the last one is drawn", () => {
    render(<Row />);
    step(400, 2);
    animate.mockClear();
    cancel.mockClear();
    drawnLeft = 250;
    step(600, 3);
    expect(cancel).toHaveBeenCalled();
    expect(glides()[0][0]).toEqual([
      { transform: "translateX(250px) scaleX(40)" },
      { transform: "translateX(600px) scaleX(40)" },
    ]);
  });

  it("snaps at animation speed 0", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    render(<Row />);
    step(400, 2);
    expect(animate).not.toHaveBeenCalled();
  });

  it("snaps entering, leaving, label changes and the row frame at animation speed 0", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    render(<Row />);
    animate.mockClear();
    combatSteps = ["cLeft", "cMid", "cRight"];
    itemLefts = { step: 100, who: 100, cLeft: -50, cMid: 1, cRight: 30 };
    whoName = "Bob";
    step(100, 2);
    expect(animate).not.toHaveBeenCalled();
    combatSteps = [];
    itemLefts = { ...itemLefts, step: 140 };
    whoName = "Carol";
    step(100, 3);
    frameLeft = -50;
    act(() => observed.at(-1)!());
    expect(animate).not.toHaveBeenCalled();
  });

  it("swaps a label that changes size in place with a fade, and keeps the others still", () => {
    combatSteps = ["cA", "cB"];
    itemLefts = { step: 100, who: 100, cA: 10, cB: 60 };
    render(<Row />);
    animate.mockClear();
    itemWidths = { cA: 90 };
    itemLefts = { step: 160, who: 100, cA: 10, cB: 120 };
    step(100, 2);
    const slides = animate.mock.calls.filter(([frames]) => "translate" in frames[0] && !("opacity" in frames[0]));
    const fades = animate.mock.calls.filter(([frames]) => frames[0].opacity === 0.15);
    expect(slides).toEqual([]);
    expect(fades).toHaveLength(1);
    expect(fades[0][1]).toEqual({ duration: 150, easing: EASE });
  });

  it("slides new steps in from the side, staggered nearest-first", () => {
    render(<Row />);
    animate.mockClear();
    combatSteps = ["farR", "near", "farL"];
    itemLefts = { step: 100, who: 100, near: 30, farL: -70, farR: 100 };
    step(100, 2);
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

  it("slides the leaving ghost out outermost-first, then closes the row", () => {
    combatSteps = ["cLeft", "cMid", "cRight"];
    itemLefts = { step: 100, who: 100, cLeft: -50, cMid: 1, cRight: 30 };
    render(<Row />);
    animate.mockClear();
    combatSteps = [];
    itemLefts = { ...itemLefts, step: 140 };
    step(100, 2);
    const exits = animate.mock.calls.filter(([frames]) => frames[0].opacity === 1 && "translate" in frames[0]);
    expect(exits.map(([frames, timing]) => ({
      from: frames[0].translate,
      to: frames[1].translate,
      delay: timing.delay,
      duration: timing.duration,
      easing: timing.easing,
      fill: timing.fill,
    }))).toEqual([
      { from: "0 0", to: "-7px 0", delay: 0, duration: 200, easing: EASE, fill: "forwards" },
      { from: "0 0", to: "7px 0", delay: 25, duration: 200, easing: EASE, fill: "forwards" },
      { from: "0 0", to: "7px 0", delay: 50, duration: 200, easing: EASE, fill: "forwards" },
    ]);
    const closing = animate.mock.calls.find(([frames]) => frames[0].translate === "-40px 0");
    expect(closing?.[1]).toEqual({ duration: 320, easing: EASE, delay: 250, fill: "backwards" });
    frameLeft = -50;
    act(() => observed.at(-1)!());
    const frameGlide = animate.mock.calls.find(([frames]) => frames[0].translate === "50px 0");
    expect(frameGlide?.[1]).toEqual({ duration: 320, easing: EASE, delay: 250, fill: "backwards" });
    frameLeft = -70;
    act(() => observed.at(-1)!());
    const laterGlide = animate.mock.calls.filter(([frames]) => frames[0].translate === "20px 0").at(-1);
    expect(laterGlide?.[1]).toEqual({ duration: 320, easing: EASE });
  });

  it("fades the turn-owner label in when its text changes", () => {
    render(<Row />);
    animate.mockClear();
    whoName = "Bob";
    step(100, 2);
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
    render(<Row />);
    step(400, 2);
    expect(animate).not.toHaveBeenCalled();
  });

  it("snaps when the game goes back, as an undo or a load does", () => {
    render(<Row />);
    step(400, 5);
    animate.mockClear();
    step(200, 2);
    expect(animate).not.toHaveBeenCalled();
    step(300, 1, 9);
    expect(animate).not.toHaveBeenCalled();
  });
});
