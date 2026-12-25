import { act, cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { resetRegenerationRings, startRegenerationRings } from "../../../animation/regenerationRings.ts";
import { RegenerationRingLayer } from "../RegenerationRingLayer.tsx";

describe("RegenerationRingLayer", () => {
  afterEach(() => {
    cleanup();
    resetRegenerationRings();
  });

  it("stacks above the hit flash and below the damage numbers", () => {
    const { container } = render(<RegenerationRingLayer reduceMotion={false} />);
    act(() => {
      startRegenerationRings([1], 1);
    });
    const layer = container.firstElementChild as HTMLElement;
    const zIndex = Number(layer.style.zIndex);
    // ParticleCanvas draws the flash at 55, FloatingNumber draws at 60.
    expect(zIndex).toBeGreaterThan(55);
    expect(zIndex).toBeLessThan(60);
  });
});
