import { readFileSync } from "node:fs";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { copyTileFace } from "../../../animation/cardTurn.ts";
import type { PhasingCue } from "../../../animation/phasingCues.ts";
import { PhasingDecoration } from "../PhasingDecoration.tsx";

const cue: PhasingCue = {
  seq: 1, incarnation: 1, direction: "in",
  durationMs: 825, startedAt: null,
};

let style: HTMLStyleElement;
beforeEach(() => {
  style = document.createElement("style");
  // happy-dom drops color-mix() in background. Preserve the declaration's
  // value on the same selector without invoking its shorthand parser.
  style.textContent = readFileSync("src/components/board/phasingDecoration.css", "utf8")
    .replaceAll(/^(\s*)background\s*:/gm, "$1--test-background:");
  document.head.append(style);
});
afterEach(() => {
  cleanup();
  style.remove();
});

// happy-dom does not compute pseudo-element styles. Check the declarations whose
// selectors match this element's pseudo-element instead.
function pseudoProperty(element: Element, pseudo: "::before" | "::after", property: string) {
  return Array.from(style.sheet!.cssRules).reduce((value, rule) => {
    if (rule.type !== CSSRule.STYLE_RULE) return value;
    const { selectorText, style } = rule as CSSStyleRule;
    return selectorText.endsWith(pseudo) && element.matches(selectorText.replaceAll(pseudo, ""))
      ? style.getPropertyValue(property) || value : value;
  }, "");
}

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
    expect(pseudoProperty(copiedDecoration, "::before", "content")).toBe('""');
    expect(pseudoProperty(copiedDecoration, "::before", "--test-background"))
      .toBe("color-mix(in oklab, var(--color-sky-500) 25%, transparent)");
    expect(pseudoProperty(copiedDecoration, "::before", "clip-path")).toBe("");
    expect(pseudoProperty(copiedDecoration, "::after", "content")).toBe("");
  });

  it.each([
    ["out", "inset(0 0 calc(100% - var(--permanent-phasing-progress)) 0)"],
    ["in", "inset(var(--permanent-phasing-progress) 0 0 0)"],
  ] as const)("moves the line down and clips the tint on phase-%s", (direction, clip) => {
    const { container } = render(<div data-permanent-card="7"><div>
      <PhasingDecoration phasedOut={direction === "out"} cue={{ ...cue, direction, startedAt: performance.now() }} />
    </div></div>);
    const sweep = container.querySelector("[data-phasing-sweep]")!;
    expect(pseudoProperty(sweep, "::before", "clip-path")).toBe(clip);
    expect(pseudoProperty(sweep, "::after", "content")).toBe('""');
    expect(pseudoProperty(sweep, "::after", "top")).toBe("var(--permanent-phasing-progress)");
    const name = getComputedStyle(sweep).animationName;
    expect(name).toBe("permanent-phasing-sweep");
    const keyframes = Array.from(style.sheet!.cssRules).find((rule): rule is CSSKeyframesRule =>
      rule.type === CSSRule.KEYFRAMES_RULE && (rule as CSSKeyframesRule).name === name);
    const stops = Array.from(keyframes?.cssRules ?? [], (rule) =>
      (rule as CSSKeyframeRule).style.getPropertyValue("--permanent-phasing-progress"));
    expect(stops).toEqual(["0%", "100%"]);
  });
});
