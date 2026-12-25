import { afterEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../stores/gameStore.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { BOARD_LAND_PRESS_MS, BOARD_LAND_PRESS_PEAK_MS } from "../boardMotion.ts";
import { playCardLanding } from "../cardLanding.ts";
import { cancelPresentationTails } from "../presentationTail.ts";

const X = 7;

afterEach(() => {
  cancelPresentationTails();
  document.body.replaceChildren();
  useGameStore.getState().reset();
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
    [undefined, "1.025 0.96"],
    [3, "1.025 0.96"],
    [4, "1.03 0.95"],
    [5, "1.03 0.95"],
    [6, "1.04 0.93"],
  ] as const)("presses a mana value %s card at %s, peaking at 30 of the 110 ms", (manaValue, scale) => {
    useGameStore.setState({
      gameState: buildGameState({
        ...(manaValue === undefined ? {} : { derived: { mana_values: { [X]: manaValue } } }),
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
});
