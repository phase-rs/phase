import { readFileSync } from "node:fs";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { copyTileFace } from "../../../animation/cardTurn.ts";
import type { PhasingCue } from "../../../animation/phasingCues.ts";
import { PhasingDecoration } from "../PhasingDecoration.tsx";

const cue: PhasingCue = {
  seq: 1, generation: 1, rewind: 0, incarnation: 1, direction: "in",
  durationMs: 825, startedAt: null,
};

let style: HTMLStyleElement;
beforeEach(() => {
  style = document.createElement("style");
  style.textContent = readFileSync("src/components/board/phasingDecoration.css", "utf8");
  document.head.append(style);
});
afterEach(() => {
  cleanup();
  style.remove();
});

describe("PhasingDecoration", () => {
  it("parks the old tint without a line until phase-in starts, then removes both after it passes", () => {
    const { container, rerender } = render(<PhasingDecoration phasedOut={false} cue={cue} />);
    expect(container.querySelector("[data-phased-out]")).not.toBeNull();
    expect(container.querySelector("[data-phasing-sweep]")).toBeNull();

    rerender(<PhasingDecoration phasedOut={false} cue={{ ...cue, startedAt: performance.now() }} />);
    const sweep = container.querySelector<HTMLElement>("[data-phasing-sweep='in']");
    expect(sweep).toHaveStyle({ animationDuration: "825ms" });
    expect(sweep).not.toHaveClass("permanent-phasing-tinted");
    expect(container.querySelector("[data-phased-out]")).toBeNull();

    rerender(<PhasingDecoration phasedOut={false} />);
    expect(container.firstChild).toBeNull();
  });

  it("marks phase-out as waiting, then sweeps and leaves the resting tint", () => {
    const waiting = { ...cue, direction: "out" } as const;
    const { container, rerender } = render(<PhasingDecoration phasedOut cue={waiting} />);
    expect(container.querySelector("[data-phasing-waiting='out']")).not.toBeNull();
    expect(container.querySelector("[data-phased-out]")).toBeNull();
    rerender(<PhasingDecoration phasedOut cue={{ ...waiting, startedAt: 0 }} />);
    expect(container.querySelector("[data-phasing-sweep='out']")).toHaveClass("permanent-phasing-tinted");
    expect(container.querySelector("[data-phased-out]")).toBeNull();
    rerender(<PhasingDecoration phasedOut />);
    expect(container.querySelector("[data-phasing-sweep]")).toBeNull();
    expect(container.querySelector("[data-phased-out]")).not.toBeNull();
  });

  it("leaves only the resting tint on a copy taken mid-sweep", () => {
    const { container } = render(<div data-permanent-card="7"><div>
      <PhasingDecoration phasedOut cue={{ ...cue, direction: "out", startedAt: performance.now() }} />
    </div></div>);
    const card = container.firstElementChild as HTMLElement;
    const picture = card.appendChild(copyTileFace(card));
    const copiedDecoration = picture.firstElementChild!.firstElementChild!;
    expect(getComputedStyle(copiedDecoration).animationName).not.toBe("permanent-phasing-sweep");
    expect(copiedDecoration).toHaveClass("permanent-phasing-tinted");
  });

  it("animates the live face with keyframes that move from top to bottom", () => {
    const { container } = render(<div data-permanent-card="7"><div>
      <PhasingDecoration phasedOut cue={{ ...cue, direction: "out", startedAt: performance.now() }} />
    </div></div>);
    const sweep = container.querySelector("[data-phasing-sweep]")!;
    const name = getComputedStyle(sweep).animationName;
    expect(name).toBe("permanent-phasing-sweep");
    const keyframes = Array.from(style.sheet!.cssRules).find((rule): rule is CSSKeyframesRule =>
      rule.type === CSSRule.KEYFRAMES_RULE && (rule as CSSKeyframesRule).name === name);
    const stops = Array.from(keyframes?.cssRules ?? [], (rule) =>
      (rule as CSSKeyframeRule).style.getPropertyValue("--permanent-phasing-progress"));
    expect(stops).toEqual(["0%", "100%"]);
  });
});
