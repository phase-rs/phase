import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CLASSIC_SHATTER_MS, playDeathShatter, SHATTER_PADDING } from "../deathShatterCanvas.ts";

const POSITION = { x: 400, y: 300, width: 60, height: 80 };
const drawn: string[] = [];
const context = {
  clearRect: vi.fn((...box: number[]) => void drawn.push(`clear ${box.join(" ")}`)),
  save: vi.fn(), restore: vi.fn(), translate: vi.fn(), rotate: vi.fn(), fillRect: vi.fn(),
  drawImage: vi.fn(() => void drawn.push("piece")),
  globalAlpha: 1, globalCompositeOperation: "source-over", fillStyle: "",
};

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"] });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(context as never);
  drawn.length = 0;
  vi.clearAllMocks();
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const play = (overrides: Partial<Parameters<typeof playDeathShatter>[1]> = {}) => {
  const onComplete = vi.fn();
  const cancel = playDeathShatter(document.createElement("canvas"), {
    position: POSITION, image: document.createElement("canvas"), onComplete, ...overrides,
  });
  drawn.length = 0;
  return { onComplete, cancel };
};

describe("the Classic break", () => {
  it("clears the name plates after every frame's pieces", () => {
    play({ keepClear: () => [{ left: 410, top: 390, right: 610, bottom: 430 }] });
    vi.advanceTimersByTime(20);
    const plate = `clear ${10 + SHATTER_PADDING} ${90 + SHATTER_PADDING} 200 40`;
    expect(drawn.at(-1)).toBe(plate);
    expect(drawn.lastIndexOf("piece")).toBeLessThan(drawn.lastIndexOf(plate));
  });

  it("cuts nothing without plates", () => {
    play();
    vi.advanceTimersByTime(20);
    expect(drawn.filter((call) => call.startsWith("clear")).every((call) => call.startsWith("clear 0 0 "))).toBe(true);
  });

  it("turns the pieces with a turned card, around its centre", () => {
    play({ angleDeg: 90 });
    vi.advanceTimersByTime(20);
    const centre = [POSITION.width / 2 + SHATTER_PADDING, POSITION.height / 2 + SHATTER_PADDING];
    // The first piece is the card's top-left corner, which a quarter turn takes to the top right.
    const [x, y] = context.translate.mock.calls[0] as unknown as [number, number];
    expect(x).toBeGreaterThan(centre[0]);
    expect(y).toBeLessThan(centre[1]);
  });

  it("says when its first frame is drawn, and a cancel reports nothing", () => {
    const onFirstFrame = vi.fn();
    const { cancel, onComplete } = play({ onFirstFrame });
    expect(onFirstFrame).not.toHaveBeenCalled();
    vi.advanceTimersByTime(40);
    expect(onFirstFrame).toHaveBeenCalledTimes(1);
    cancel();
    vi.advanceTimersByTime(CLASSIC_SHATTER_MS * 3);
    expect(onComplete).not.toHaveBeenCalled();
  });
});
