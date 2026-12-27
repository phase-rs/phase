import { afterEach, describe, expect, it } from "vitest";

import type { CardPose } from "../../components/animation/cardVfx/cardAnchors.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import {
  BOARD_CAST_MS,
  BOARD_LAND_MS,
  BOARD_LAND_PRESS_MS,
  BOARD_LAND_PRESS_PEAK_MS,
  boardFlightFrame,
  boardFlightMs,
} from "../boardMotion.ts";
import { landingSpecFor, type LandingSpec } from "../landingSpec.ts";

const X = 7;
const FROM: CardPose = { x: 100, y: 200, w: 60, h: 84, angleDeg: 0 };
const TO: CardPose = { x: 300, y: 200, w: 60, h: 84, angleDeg: 0 };

afterEach(() => {
  document.body.replaceChildren();
  useGameStore.getState().reset();
});

describe("boardFlightFrame landing", () => {
  it("travels on t^1.6 only with a landing spec; casts and spell fades keep the smoothstep", () => {
    const landing: LandingSpec = { power: 1.6, pressX: 1.025, pressY: 0.96, specks: 70, dust: true };
    // A quarter of the way: smoothstep progress is 0.15625, not a linear 0.25.
    const t = 0.25;
    const smooth = t * t * (3 - 2 * t);
    expect(smooth).toBe(0.15625);
    const permanent = boardFlightFrame("resolve-permanent", FROM, TO, BOARD_LAND_MS * t, BOARD_LAND_MS, 0, landing);
    expect(permanent.x).toBeCloseTo(FROM.x + (TO.x - FROM.x) * t ** 1.6, 6);
    expect(permanent.x).not.toBeCloseTo(FROM.x + (TO.x - FROM.x) * smooth, 3);

    const cast = boardFlightFrame("cast", FROM, TO, BOARD_CAST_MS * t, BOARD_CAST_MS, 0, null);
    expect(cast.x).toBeCloseTo(FROM.x + (TO.x - FROM.x) * smooth, 6);
    expect(cast.x).not.toBeCloseTo(FROM.x + (TO.x - FROM.x) * t, 3);
    const fadeMs = boardFlightMs("resolve-spell");
    const fade = boardFlightFrame("resolve-spell", FROM, TO, fadeMs * t, fadeMs, 0, null);
    expect(fade.x).toBeCloseTo(FROM.x + (TO.x - FROM.x) * smooth, 6);
    expect(fade.x).not.toBeCloseTo(FROM.x + (TO.x - FROM.x) * t, 3);
    expect(fade.alpha).toBeCloseTo(1 - smooth, 6);
    expect(fade.alpha).not.toBeCloseTo(1 - t, 3);
  });

  it("presses deepest 30 ms after touchdown and is back at rest at 110 ms", () => {
    const landing: LandingSpec = { power: 1.6, pressX: 1.03, pressY: 0.95, specks: 110, dust: true };
    const after = (ms: number) =>
      boardFlightFrame("resolve-permanent", FROM, TO, BOARD_LAND_MS + ms, BOARD_LAND_MS, BOARD_LAND_PRESS_MS, landing);

    expect(after(0).scaleX).toBeCloseTo(1, 6);
    expect(after(0).scaleY).toBeCloseTo(1, 6);
    expect(after(BOARD_LAND_PRESS_PEAK_MS - 1).scaleX).toBeCloseTo(1 + (29 / 30) * 0.03, 6);
    const peak = after(BOARD_LAND_PRESS_PEAK_MS);
    expect(peak.scaleX).toBeCloseTo(1.03, 6);
    expect(peak.scaleY).toBeCloseTo(0.95, 6);
    expect(after(BOARD_LAND_PRESS_PEAK_MS - 1).scaleX).toBeLessThan(peak.scaleX);
    expect(after(BOARD_LAND_PRESS_PEAK_MS + 1).scaleX).toBeLessThan(peak.scaleX);
    // On the slower way up: 40 ms after the peak, halfway back.
    expect(after(70).scaleX).toBeCloseTo(1 + 0.5 * 0.03, 6);
    expect(after(BOARD_LAND_PRESS_MS).scaleX).toBeCloseTo(1, 6);
    expect(after(BOARD_LAND_PRESS_MS).scaleY).toBeCloseTo(1, 6);
    expect(after(BOARD_LAND_PRESS_MS + 16).scaleX).toBeCloseTo(1, 6);
  });

  it("uses the landing spec's band press at its peak", () => {
    useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { [X]: 6 } } }) });
    const spec = landingSpecFor(X);
    const peak = boardFlightFrame(
      "resolve-permanent", FROM, TO,
      BOARD_LAND_MS + BOARD_LAND_PRESS_PEAK_MS, BOARD_LAND_MS, BOARD_LAND_PRESS_MS, spec,
    );
    expect(peak.scaleX).toBeCloseTo(1.04, 6);
    expect(peak.scaleY).toBeCloseTo(0.93, 6);
  });
});
