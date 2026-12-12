import { describe, expect, it } from "vitest";
import { advanceCarry, beginCarry, carryTransform, createCarrySimulation, sampleCarry } from "../cardCarry.ts";

const runSeconds = (sim: Parameters<typeof advanceCarry>[0], seconds: number) => {
  for (let time = 0; time < seconds; time += 0.004) advanceCarry(sim, 0.004);
};

describe("card carry", () => {
  it("lifts and straightens a fanned card, then restores exactly the resting pose", () => {
    const sim = createCarrySimulation(-13);
    const rest = carryTransform(sim);
    beginCarry(sim, { centerX: 100, centerY: 200 }, -13);
    sampleCarry(sim, { x: 10, y: -10 }, { x: 110, y: 190 });
    runSeconds(sim, 0.6);
    expect(carryTransform(sim)).toContain("rotate(0deg) scale(1.21)");

    sim.held = false;
    runSeconds(sim, 1.6);
    expect(carryTransform(sim)).toBe(rest);
  });

  it("trails in screen axes and swings in opposite directions above and below the grip center", () => {
    const above = createCarrySimulation(12);
    const below = createCarrySimulation(12);
    for (const [sim, y] of [[above, 180], [below, 220]] as const) {
      beginCarry(sim, { centerX: 100, centerY: 200 }, 12);
      sampleCarry(sim, { x: 0, y: 0 }, { x: 100, y });
      runSeconds(sim, 0.4);
      sampleCarry(sim, { x: 120, y: -80 });
      runSeconds(sim, 0.028);
    }
    expect(above.smooth.x - above.target.x).toBeLessThan(0);
    expect(above.smooth.y - above.target.y).toBeGreaterThan(0);
    expect(above.tiltX.value).toBeGreaterThan(0);
    expect(above.tiltY.value).toBeGreaterThan(0);
    expect(above.roll.value).toBeLessThan(0);
    expect(below.roll.value).toBeGreaterThan(0);
    expect(carryTransform(above)).toMatch(/^perspective\(520px\) translate3d\(.*\) rotateX\(.*\) rotateY\(.*\) rotate\(.*\) scale\(.*\)$/);
  });

  it("preserves its spring pose when re-grabbed before landing, without inheriting the earlier pointer velocity", () => {
    const sim = createCarrySimulation();
    beginCarry(sim, null, 0);
    sampleCarry(sim, { x: 0, y: 0 });
    sampleCarry(sim, { x: 80, y: -100 });
    runSeconds(sim, 0.12);
    expect(sim.lift.value).toBeGreaterThan(0.5);
    expect(sim.velocity.x).toBeGreaterThan(0);
    const { value, velocity } = sim.lift;
    sim.held = false;
    beginCarry(sim, null, 0);
    expect(sim.lift).toEqual({ value, velocity });
    expect(sim.velocity).toEqual({ x: 0, y: 0 });
  });
});
