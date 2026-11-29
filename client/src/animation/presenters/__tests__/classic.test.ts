import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const screenShake = vi.hoisted(() => ({ apply: vi.fn() }));
vi.mock("../../../components/animation/ScreenShake.tsx", () => ({
  applyScreenShake: screenShake.apply,
}));

import { audioManager } from "../../../audio/AudioManager.ts";
import { createClassicPresenter } from "../classic.ts";

function presenter(reduceMotion: boolean | null = false) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  return createClassicPresenter({
    containerRef: { current: container },
    particleRef: { current: null },
    pace: 1,
    vfxQuality: "full",
    reduceMotion,
    getPosition: () => undefined,
    setFloats: () => {},
    setDeathClones: () => {},
    setReveals: () => {},
    setCastArcs: () => {},
    setMillReveals: () => {},
    setRippleReveals: () => {},
    setMeldForges: () => {},
    setVignette: () => {},
    addPendingDeath: () => {},
    scheduleStepTimeout: () => {},
  });
}

/** A node with a fixed box, laid out as the browser would report it. */
function nodeAt(attribute: string, value: string, left: number, top: number): HTMLElement {
  const element = document.createElement("div");
  element.setAttribute(attribute, value);
  element.getBoundingClientRect = () => new DOMRect(left, top, 40, 60);
  // `cardAnchors` only accepts a laid-out surface.
  Object.defineProperty(element, "offsetWidth", { configurable: true, value: 40 });
  Object.defineProperty(element, "offsetHeight", { configurable: true, value: 60 });
  document.body.appendChild(element);
  return element;
}

beforeEach(() => {
  screenShake.apply.mockClear();
  vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
});

afterEach(() => {
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

describe("screen shake under reduced motion", () => {
  it("leaves the board still for a damage hit", () => {
    presenter(true).landDamageHit({ x: 10, y: 20 }, 9, false);

    expect(screenShake.apply).not.toHaveBeenCalled();
  });

  it("leaves the board still for a forge or flurry shake", () => {
    presenter(true).screenShake("heavy");

    expect(screenShake.apply).not.toHaveBeenCalled();
  });

  it("still shakes when motion is allowed", () => {
    presenter(false).landDamageHit({ x: 10, y: 20 }, 9, false);

    expect(screenShake.apply).toHaveBeenCalledOnce();
  });
});

describe("the rendered stack's position", () => {
  it("uses the object's own entry when it is on the stack", () => {
    nodeAt("data-stack-entry", "9", 700, 100);
    nodeAt("data-stack-pile-scroller", "", 0, 0);

    const position = presenter().stackPosition(9);

    expect(position).toEqual({ x: 720, y: 130 });
  });

  it("uses a collapsed group's entry that lists the object", () => {
    const entry = nodeAt("data-stack-entry", "12", 500, 60);
    entry.setAttribute("data-grouped-ids", "9 12");

    const position = presenter().stackPosition(9);

    expect(position).toEqual({ x: 520, y: 90 });
  });

  it("falls back to the rendered stack panel when the entry is gone", () => {
    nodeAt("data-stack-pile-scroller", "", 600, 200);

    const position = presenter().stackPosition(9);

    expect(position).toEqual({ x: 620, y: 230 });
  });

  it("keeps the pre-rendered point when no stack is on screen", () => {
    const position = presenter().stackPosition(9);

    expect(position).toEqual({ x: window.innerWidth * 0.75, y: window.innerHeight * 0.4 });
  });
});
