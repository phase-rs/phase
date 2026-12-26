import { afterEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../stores/gameStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { BOARD_ARRIVAL_FLASH_MS, BOARD_LAND_PRESS_MS, BOARD_LAND_PRESS_PEAK_MS } from "../boardMotion.ts";
import { flashCardArrival, playCardLanding } from "../cardLanding.ts";
import { cancelPresentationTails } from "../presentationTail.ts";

const X = 7;

afterEach(() => {
  cancelPresentationTails();
  document.body.replaceChildren();
  useGameStore.getState().reset();
  vi.useRealTimers();
});

function animatedElement() {
  const element = document.createElement("div");
  const animate = vi.fn((_frames: Keyframe[], _options?: KeyframeAnimationOptions) => ({
    cancel: vi.fn(),
    finished: Promise.resolve(),
  }));
  Object.defineProperty(element, "animate", { configurable: true, value: animate });
  return { element, animate };
}

describe("playCardLanding", () => {
  it.each([
    ["Raise the Alarm's Soldier token", 0, true, "1.025 0.96"],
    ["Llanowar Elves", 1, false, "1.025 0.96"],
    ["Centaur Courser", 3, false, "1.025 0.96"],
    ["Hill Giant", 4, false, "1.03 0.95"],
    ["Serra Angel", 5, false, "1.03 0.95"],
    ["Colossal Dreadmaw", 6, false, "1.04 0.93"],
  ] as const)("presses %s (mana value %i) at %s, peaking at 30 of the 110 ms", (name, manaValue, isToken, scale) => {
    const card = gameObjectFactory.withId(X).named(name).params(isToken ? { is_token: true } : {}).build();
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(card),
        // Raise the Alarm's Soldier token has mana value 0, so the engine omits it from mana_values.
        ...(isToken ? {} : { derived: { mana_values: { [X]: manaValue } } }),
      }),
    });
    const { element, animate } = animatedElement();
    playCardLanding(element, X, 1.5, 5);

    expect(animate).toHaveBeenCalledTimes(1);
    const [frames, timing] = animate.mock.calls[0]!;
    expect(frames).toEqual([
      { scale: "1 1" },
      { scale, offset: BOARD_LAND_PRESS_PEAK_MS / BOARD_LAND_PRESS_MS },
      { scale: "1 1" },
    ]);
    expect(timing).toEqual({ duration: BOARD_LAND_PRESS_MS * 1.5, easing: "linear" });
  });

  it("presses nothing at pace 0, on an aborted signal, or where the Web Animations API is missing", () => {
    const { element, animate } = animatedElement();
    const aborted = new AbortController();
    aborted.abort();
    playCardLanding(element, X, 0, 5);
    playCardLanding(element, X, 1, 5, aborted.signal);
    expect(animate).not.toHaveBeenCalled();

    const bare = document.createElement("div");
    expect(() => playCardLanding(bare, X, 1, 5)).not.toThrow();
  });
});

describe("flashCardArrival", () => {
  it("keeps the still ring for its scaled duration, then removes it", () => {
    vi.useFakeTimers();
    const element = document.createElement("div");
    flashCardArrival(element, 2, 5);
    expect(element.querySelector("[data-arrival-flash]")).not.toBeNull();
    vi.advanceTimersByTime(BOARD_ARRIVAL_FLASH_MS * 2 - 1);
    expect(element.querySelector("[data-arrival-flash]")).not.toBeNull();
    vi.advanceTimersByTime(1);
    expect(element.querySelector("[data-arrival-flash]")).toBeNull();
  });

  it("attaches nothing at pace 0 or on an aborted signal", () => {
    const element = document.createElement("div");
    const aborted = new AbortController();
    aborted.abort();
    flashCardArrival(element, 0, 5);
    flashCardArrival(element, 1, 5, aborted.signal);
    expect(element.querySelector("[data-arrival-flash]")).toBeNull();
  });
});
