import { describe, expect, it } from "vitest";

import { COMBAT_STRIKE_BANDS } from "../combatStrike";
import { SWING_SQUASH_MS, swingPoseAt, type SwingPose, type SwingShape, touchPoint } from "../swingPath";

const BANDS = [
  COMBAT_STRIKE_BANDS.light,
  COMBAT_STRIKE_BANDS.medium,
  COMBAT_STRIKE_BANDS.heavy,
  COMBAT_STRIKE_BANDS.colossal,
];
const QUICK = COMBAT_STRIKE_BANDS.light;
const HEAVY = COMBAT_STRIKE_BANDS.heavy;

function sample(band: SwingShape, stepMs = 1): SwingPose[] {
  const poses: SwingPose[] = [];
  for (let t = 0; t <= band.flightMs + band.returnMs; t += stepMs) {
    poses.push(swingPoseAt(t, band));
  }
  return poses;
}

describe("swingPoseAt", () => {
  it("rests before the start and after the whole swing, on the line", () => {
    for (const band of BANDS) {
      const total = band.flightMs + band.returnMs;
      const rest = { s: 0, lift: 0, pitch: 0, roll: 0, squash: 0 };
      expect(swingPoseAt(0, band)).toEqual(rest);
      expect(swingPoseAt(-1, band)).toEqual(rest);
      expect(swingPoseAt(total, band)).toEqual(rest);
      expect(swingPoseAt(total + 1000, band)).toEqual(rest);
    }
  });

  it("reaches the target at contact from both sides, without a jump", () => {
    for (const band of BANDS) {
      expect(swingPoseAt(band.flightMs, band).s).toBe(1);
      expect(swingPoseAt(band.flightMs - 0.001, band).s).toBeCloseTo(1, 3);
      expect(swingPoseAt(band.flightMs, band).lift).toBeCloseTo(
        swingPoseAt(band.flightMs - 0.001, band).lift,
        3,
      );
    }
  });

  it("keeps position and raise continuous through every key", () => {
    for (const band of BANDS) {
      const total = band.flightMs + band.returnMs;
      let previous = swingPoseAt(0, band);
      for (let t = 1; t <= total; t += 1) {
        const pose = swingPoseAt(t, band);
        expect(Math.abs(pose.s - previous.s)).toBeLessThan(0.03);
        expect(Math.abs(pose.lift - previous.lift)).toBeLessThan(0.03);
        previous = pose;
      }
    }
  });

  it("winds back before it lunges, deeper for the heavy strike", () => {
    const quickMin = Math.min(...sample(QUICK).map((pose) => pose.s));
    const heavyMin = Math.min(...sample(HEAVY).map((pose) => pose.s));

    expect(quickMin).toBeCloseTo(-0.08, 2);
    expect(quickMin).toBeGreaterThanOrEqual(-0.081);
    expect(heavyMin).toBeLessThanOrEqual(-0.119);
    expect(heavyMin).toBeGreaterThanOrEqual(-0.125);
    expect(heavyMin).toBeLessThan(quickMin);
  });

  it("creeps through the heavy wind-up instead of lunging with the quick one", () => {
    // At 60% of the flight the quick strike is already past home, while the
    // heavy one is still back near its wind-up.
    expect(swingPoseAt(QUICK.flightMs * 0.6, QUICK).s).toBeGreaterThan(0);
    expect(swingPoseAt(HEAVY.flightMs * 0.6, HEAVY).s).toBeLessThan(0);

    // Between 30% and 60% the heavy card barely advances.
    const creep =
      swingPoseAt(HEAVY.flightMs * 0.6, HEAVY).s - swingPoseAt(HEAVY.flightMs * 0.3, HEAVY).s;
    expect(creep).toBeGreaterThan(0);
    expect(creep).toBeLessThan(0.05);

    expect(swingPoseAt(HEAVY.flightMs, HEAVY).s).toBe(1);
  });

  it("raises the card to the band's arc and sets it back down", () => {
    for (const band of BANDS) {
      const peak = Math.max(...sample(band).map((pose) => pose.lift));
      expect(peak).toBeCloseTo(band.arc, 2);
      expect(swingPoseAt(band.flightMs + band.returnMs - 1, band).lift).toBeLessThan(0.01);
    }
  });

  it("squashes only after contact, briefly", () => {
    for (const band of BANDS) {
      expect(swingPoseAt(band.flightMs - 1, band).squash).toBe(0);
      expect(swingPoseAt(band.flightMs, band).squash).toBe(0);
      expect(
        swingPoseAt(band.flightMs + SWING_SQUASH_MS / 2, band).squash,
      ).toBeGreaterThan(0);
      expect(
        swingPoseAt(band.flightMs + SWING_SQUASH_MS / 2, band).squash,
      ).toBeLessThanOrEqual(0.05 + 0.07 * band.arc);
      expect(swingPoseAt(band.flightMs + SWING_SQUASH_MS, band).squash).toBe(0);
    }
  });

  it("pitches into the lunge and back on the return", () => {
    for (const band of BANDS) {
      expect(swingPoseAt(band.flightMs * 0.85, band).pitch).toBeGreaterThan(0);
      expect(
        swingPoseAt(band.flightMs + band.returnMs * 0.1, band).pitch,
      ).toBeLessThan(0);
    }
  });

  it("returns without overshooting past home", () => {
    for (const band of BANDS) {
      let previous = 1;
      for (let t = band.flightMs; t < band.flightMs + band.returnMs; t += 1) {
        const s = swingPoseAt(t, band).s;
        expect(s).toBeLessThanOrEqual(previous);
        expect(s).toBeGreaterThanOrEqual(0);
        previous = s;
      }
    }
  });
});

describe("sampled combat pitch", () => {
  it("uses the outgoing side before contact and the returning side at contact", () => {
    for (const band of BANDS) {
      const before = swingPoseAt(band.flightMs - 1, band, true);
      const contact = swingPoseAt(band.flightMs, band, true);
      const expectedSpeed = (swingPoseAt(band.flightMs + 8, band).s - 1) / 8 * 100;
      expect(before.pitch).toBeGreaterThan(0);
      expect(contact.pitch).toBeCloseTo(Math.min(24, Math.max(-14, expectedSpeed * 22)) * (.5 + band.arc / 2));
      expect(contact.pitch).toBeLessThan(0);
      expect(swingPoseAt(.1, band, true).pitch).toBeLessThan(0);
    }
  });
});

describe("touchPoint", () => {
  const target = new DOMRect(200, 700, 40, 20);

  it("stops a box with its edge against the target, wherever the target is", () => {
    // From above, from below, from the left, and at a slant.
    expect(touchPoint({ x: 220, y: 100 }, target, 60, 45)).toEqual({ x: 220, y: 655 });
    expect(touchPoint({ x: 220, y: 900 }, target, 60, 45)).toEqual({ x: 220, y: 765 });
    expect(touchPoint({ x: 20, y: 710 }, target, 60, 45)).toEqual({ x: 140, y: 710 });
    const slant = touchPoint({ x: 820, y: 110 }, target, 60, 45);
    expect(slant.y).toBeCloseTo(655);
    expect(slant.x).toBeGreaterThan(220);
  });

  it("gives the point on the target's edge for a point", () => {
    expect(touchPoint({ x: 220, y: 100 }, target)).toEqual({ x: 220, y: 700 });
  });

  it("leaves a box that already touches the target where it is", () => {
    expect(touchPoint({ x: 225, y: 680 }, target, 60, 45)).toEqual({ x: 225, y: 680 });
  });
});
