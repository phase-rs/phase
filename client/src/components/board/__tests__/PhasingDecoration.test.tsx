import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import type { PhasingCue } from "../../../animation/phasingCues.ts";
import { PhasingDecoration } from "../PhasingDecoration.tsx";

const cue: PhasingCue = {
  seq: 1, generation: 1, rewind: 0, incarnation: 1, direction: "in",
  durationMs: 825, startedAt: null,
};

afterEach(cleanup);

describe("PhasingDecoration", () => {
  it("parks the old tint without a line until phase-in starts, then removes both after it passes", () => {
    const { container, rerender } = render(<PhasingDecoration phasedOut={false} cue={cue} />);
    expect(container.querySelector("[data-phased-out]")).not.toBeNull();
    expect(container.querySelector("[data-phasing-sweep]")).toBeNull();

    rerender(<PhasingDecoration phasedOut={false} cue={{ ...cue, startedAt: performance.now() }} />);
    const sweep = container.querySelector<HTMLElement>("[data-phasing-sweep='in']");
    expect(sweep).toHaveStyle({ animationDuration: "825ms" });
    expect(sweep?.querySelector<HTMLElement>("[data-phasing-tint]")?.style.clipPath)
      .toBe("inset(var(--permanent-phasing-progress) 0 0 0)");
    expect(container.querySelector("[data-phased-out]")).toBeNull();

    rerender(<PhasingDecoration phasedOut={false} />);
    expect(container.firstChild).toBeNull();
  });

  it("keeps phase-out untinted while waiting, clips the tint during the sweep, then leaves the main tint", () => {
    const waiting = { ...cue, direction: "out" } as const;
    const { container, rerender } = render(<PhasingDecoration phasedOut cue={waiting} />);
    expect(container.firstChild).toBeNull();
    rerender(<PhasingDecoration phasedOut cue={{ ...waiting, startedAt: 0 }} />);
    expect(container.querySelector<HTMLElement>("[data-phasing-sweep='out'] [data-phasing-tint]")?.style.clipPath)
      .toBe("inset(0 0 calc(100% - var(--permanent-phasing-progress)) 0)");
    expect(container.querySelector("[data-phased-out]")).toBeNull();
    rerender(<PhasingDecoration phasedOut />);
    expect(container.querySelector("[data-phasing-sweep]")).toBeNull();
    expect(container.querySelector("[data-phased-out]")).not.toBeNull();
  });
});
