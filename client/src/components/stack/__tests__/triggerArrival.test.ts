import { describe, expect, it } from "vitest";

import { triggerArrival } from "../triggerArrival.ts";

describe("triggerArrival", () => {
  it("waits half a second at the reference speed", () => {
    expect(triggerArrival(0, 1, 1)).toEqual({ delay: 0.5, duration: 0.26, ease: "easeOut" });
  });

  it("shortens with the animation speed and never lengthens", () => {
    expect(triggerArrival(0, 1, 0.5)).toMatchObject({ delay: 0.25, duration: 0.13 });
    expect(triggerArrival(0, 1, 2)).toMatchObject({ delay: 0.5, duration: 0.26 });
  });

  it.each([
    { pacing: 1, speed: 0 },
    { pacing: 0, speed: 1 },
  ])("is immediate at pacing $pacing and speed $speed", ({ pacing, speed }) => {
    expect(triggerArrival(3, pacing, speed)).toEqual({ delay: 0, duration: 0 });
  });
});
