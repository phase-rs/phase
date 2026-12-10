import { describe, expect, it } from "vitest";

import {
  COMMANDER_ARM_PX,
  decideCardRelease,
  HAND_PLAY_THRESHOLD_PX,
  isCardArmed,
  isCommanderArmed,
  movedPastPanStart,
  type CardReleaseInput,
} from "../release";

const base = (overrides: Partial<CardReleaseInput>): CardReleaseInput => ({
  source: "hand",
  offset: { x: 0, y: 0 },
  insideHand: false,
  reorderAllowed: true,
  eligible: true,
  disabled: false,
  ...overrides,
});

describe("card release decision", () => {
  it("reorders a release inside the hand before considering a play", () => {
    expect(decideCardRelease(base({
      insideHand: true,
      offset: { x: 0, y: -200 },
    }))).toEqual({ kind: "reorder" });
    // A sorted/filtered hand sends nothing at all from inside the fan.
    expect(decideCardRelease(base({
      insideHand: true,
      reorderAllowed: false,
      offset: { x: 0, y: -200 },
    }))).toEqual({ kind: "return" });
  });

  it("plays a hand card only past -64 px, and only with an offered action", () => {
    expect(decideCardRelease(base({ offset: { x: 0, y: HAND_PLAY_THRESHOLD_PX } })))
      .toEqual({ kind: "return" });
    expect(decideCardRelease(base({ offset: { x: 0, y: HAND_PLAY_THRESHOLD_PX - 1 } })))
      .toEqual({ kind: "play" });
    expect(decideCardRelease(base({
      offset: { x: 0, y: HAND_PLAY_THRESHOLD_PX - 1 },
      eligible: false,
    }))).toEqual({ kind: "refuse" });
    // Below the line nothing is armed, so an ineligible card just returns.
    expect(decideCardRelease(base({
      offset: { x: 0, y: HAND_PLAY_THRESHOLD_PX + 10 },
      eligible: false,
    }))).toEqual({ kind: "return" });
  });

  it("uses the shallower wing/companion band and the commander's upward rule", () => {
    expect(decideCardRelease(base({ source: "wing", offset: { x: 0, y: -20 } })))
      .toEqual({ kind: "return" });
    expect(decideCardRelease(base({ source: "wing", offset: { x: 0, y: -21 } })))
      .toEqual({ kind: "play" });
    expect(decideCardRelease(base({
      source: "companion",
      offset: { x: 0, y: -21 },
      eligible: false,
    }))).toEqual({ kind: "refuse" });

    expect(decideCardRelease(base({ source: "commander", offset: { x: 0, y: -1 } })))
      .toEqual({ kind: "return" });
    expect(decideCardRelease(base({ source: "commander", offset: { x: 0, y: -79 } })))
      .toEqual({ kind: "return" });
    expect(decideCardRelease(base({ source: "commander", offset: { x: 0, y: -80 } })))
      .toEqual({ kind: "play" });
    // Sideways-dominant: 80 px up is not enough when |dx| is larger.
    expect(decideCardRelease(base({ source: "commander", offset: { x: 81, y: -80 } })))
      .toEqual({ kind: "return" });
  });

  it("never sends while an overlay owns the board", () => {
    expect(decideCardRelease(base({
      disabled: true,
      offset: { x: 0, y: HAND_PLAY_THRESHOLD_PX - 40 },
    }))).toEqual({ kind: "return" });
  });

  it("distinguishes a click from a drag at the pan start", () => {
    expect(movedPastPanStart({ x: 1, y: 1 })).toBe(false);
    expect(movedPastPanStart({ x: 4, y: 0 })).toBe(true);
    expect(movedPastPanStart({ x: 0, y: -70 })).toBe(true);
  });

  it("requires the commander band to be upward and vertically dominant", () => {
    expect(isCommanderArmed({ x: 0, y: -COMMANDER_ARM_PX })).toBe(true);
    expect(isCommanderArmed({ x: 0, y: -COMMANDER_ARM_PX + 1 })).toBe(false);
    expect(isCommanderArmed({ x: 90, y: -80 })).toBe(false);
    expect(isCommanderArmed({ x: -90, y: -200 })).toBe(true);
  });

  it("derives the armed display per source from the same thresholds", () => {
    expect(isCardArmed("hand", { x: 0, y: -63 })).toBe(false);
    expect(isCardArmed("hand", { x: 0, y: -65 })).toBe(true);
    expect(isCardArmed("wing", { x: 0, y: -21 })).toBe(true);
    expect(isCardArmed("companion", { x: 0, y: -19 })).toBe(false);
    expect(isCardArmed("commander", { x: 0, y: -80 })).toBe(true);
  });
});
