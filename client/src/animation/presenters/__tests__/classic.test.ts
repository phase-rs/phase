import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const screenShake = vi.hoisted(() => ({ apply: vi.fn() }));
vi.mock("../../../components/animation/ScreenShake.tsx", () => ({
  applyScreenShake: screenShake.apply,
}));

import { audioManager } from "../../../audio/AudioManager.ts";
import { createClassicPresenter } from "../classic.ts";

function presenter(reduceMotion: boolean | null = false, board?: DOMRect) {
  const container = document.createElement("div");
  if (board) container.getBoundingClientRect = () => board;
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
function nodeAt(
  attribute: string,
  value: string,
  left: number,
  top: number,
  width = 40,
  height = 60,
): HTMLElement {
  const element = document.createElement("div");
  element.setAttribute(attribute, value);
  element.getBoundingClientRect = () => new DOMRect(left, top, width, height);
  // `cardAnchors` only accepts a laid-out surface.
  Object.defineProperty(element, "offsetWidth", { configurable: true, value: width });
  Object.defineProperty(element, "offsetHeight", { configurable: true, value: height });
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
    nodeAt("data-stack-pile-scroller", "", 0, 0, 1024, 768);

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

  it("aims at the visible peek of a collapsed right-docked stack", () => {
    // The panel slid right by its width minus the peek: only 964..1000 shows,
    // so the entry's slot (976..1096) is not wholly shown.
    const board = new DOMRect(0, 0, 1000, 800);
    nodeAt("data-testid", "stack-panel", 964, 100, 400, 300);
    nodeAt("data-stack-pile-scroller", "", 964, 100, 400, 300);
    const entry = nodeAt("data-stack-entry", "9", 976, 120, 120, 168);

    const position = presenter(false, board).stackPosition(9);

    // Its laid-out centre (1036) is off the board; the peek's visible centre is not.
    expect(entry.getBoundingClientRect().left + entry.getBoundingClientRect().width / 2).toBe(1036);
    expect(position).toEqual({ x: 982, y: 250 });
  });

  it("aims at the visible peek of a collapsed left-docked stack", () => {
    // Slid left: the panel's right edge keeps 64px on the board, the entry none.
    const board = new DOMRect(0, 0, 1000, 800);
    nodeAt("data-testid", "stack-panel", -336, 100, 400, 300);
    nodeAt("data-stack-pile-scroller", "", -336, 100, 400, 300);
    nodeAt("data-stack-entry", "9", -324, 120, 120, 168);

    const position = presenter(false, board).stackPosition(9);

    expect(position).toEqual({ x: 32, y: 250 });
  });

  it("falls back to the visible panel when its entry is scrolled out of the pile", () => {
    const board = new DOMRect(0, 0, 1000, 800);
    nodeAt("data-testid", "stack-panel", 100, 100, 300, 400);
    nodeAt("data-stack-pile-scroller", "", 100, 200, 300, 300);
    // Laid out above the scroller's window, so its rect is not a visible aim.
    nodeAt("data-stack-entry", "9", 120, 0, 120, 168);

    const position = presenter(false, board).stackPosition(9);

    expect(position).toEqual({ x: 250, y: 300 });
  });

  it("keeps the pre-rendered point when the whole stack is off the board", () => {
    const board = new DOMRect(0, 0, 1000, 800);
    nodeAt("data-testid", "stack-panel", -500, 100, 400, 300);
    nodeAt("data-stack-pile-scroller", "", -500, 100, 400, 300);
    nodeAt("data-stack-entry", "9", -488, 120, 120, 168);

    const position = presenter(false, board).stackPosition(9);

    expect(position).toEqual({ x: window.innerWidth * 0.75, y: window.innerHeight * 0.4 });
  });

  it("keeps the pre-rendered point when no stack is on screen", () => {
    const position = presenter().stackPosition(9);

    expect(position).toEqual({ x: window.innerWidth * 0.75, y: window.innerHeight * 0.4 });
  });
});
