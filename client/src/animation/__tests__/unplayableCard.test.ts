import { describe, expect, it } from "vitest";

import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import {
  UNPLAYABLE_GLIDE_MS,
  UNPLAYABLE_HOP_PX,
  UNPLAYABLE_ROSE_EDGE,
  UNPLAYABLE_ROSE_FADE_CLICK,
  UNPLAYABLE_ROSE_FADE_MS,
  UNPLAYABLE_ROSE_FADE_RELEASE,
  UNPLAYABLE_ROSE_MS,
  UNPLAYABLE_SHAKE_MS,
  UNPLAYABLE_SHAKE_PX,
  unplayableHopFrames,
  unplayableShakeFrames,
} from "../unplayableCard.ts";

/** The x/y offsets of a sample string like "-2.5px 3px". */
function splitTranslate(value: string): { x: number; y: number } {
  const [x, y] = value.split(" ");
  return { x: Number.parseFloat(x), y: Number.parseFloat(y) };
}

describe("unplayable card refusal frames", () => {
  it("shakes two fading cycles capped at 5px, starting and ending at rest", () => {
    const frames = unplayableShakeFrames();

    expect(frames).toHaveLength(17);
    expect(frames[0]).toBe(0);
    expect(Math.abs(frames[frames.length - 1])).toBeLessThan(1e-9);
    expect(Math.max(...frames)).toBeCloseTo(UNPLAYABLE_SHAKE_PX * (1 - 0.125), 6);
    expect(Math.max(...frames)).toBeLessThanOrEqual(UNPLAYABLE_SHAKE_PX);
    expect(Math.min(...frames)).toBeGreaterThanOrEqual(-UNPLAYABLE_SHAKE_PX);
    // Both directions: the mock-up's sine, not a one-sided nudge.
    expect(Math.max(...frames)).toBeGreaterThan(0);
    expect(Math.min(...frames)).toBeLessThan(0);
  });

  it("hops 9px with the same fading side shake", () => {
    const { translate } = unplayableHopFrames();
    const frames = translate.map(splitTranslate);

    expect(frames).toHaveLength(17);
    expect(frames[0]).toEqual({ x: 0, y: 0 });
    expect(Math.abs(frames[frames.length - 1].x)).toBeLessThan(1e-9);
    expect(Math.abs(frames[frames.length - 1].y)).toBeLessThan(1e-9);
    expect(Math.min(...frames.map((frame) => frame.y))).toBeCloseTo(-UNPLAYABLE_HOP_PX, 6);
    expect(Math.max(...frames.map((frame) => Math.abs(frame.x)))).toBeLessThanOrEqual(
      UNPLAYABLE_SHAKE_PX,
    );
  });
});

/** The delay a fade class declares. */
function fadeDelay(fadeClass: string): number {
  const match = /--rose-fade-delay:(\d+)ms/.exec(fadeClass);
  if (match === null) throw new Error(`no delay in ${fadeClass}`);
  return Number(match[1]);
}

describe("unplayable rose edge fade", () => {
  it("fades for 340ms and ends where the edge used to be cut", () => {
    expect(UNPLAYABLE_ROSE_FADE_MS).toBe(340);
    // A click used to hold 900ms then cut.
    expect(fadeDelay(UNPLAYABLE_ROSE_FADE_CLICK) + UNPLAYABLE_ROSE_FADE_MS).toBe(UNPLAYABLE_ROSE_MS);
    // A release used to hold through the shake and the glide, then cut.
    expect(fadeDelay(UNPLAYABLE_ROSE_FADE_RELEASE) + UNPLAYABLE_ROSE_FADE_MS).toBe(
      UNPLAYABLE_SHAKE_MS + UNPLAYABLE_GLIDE_MS,
    );
    // 110ms into the glide: the edge stays whole for the shake and the first of the glide.
    expect(fadeDelay(UNPLAYABLE_ROSE_FADE_RELEASE) - UNPLAYABLE_SHAKE_MS).toBe(110);
  });

  it("is a 340ms ease-out animation that holds its end, off under reduced motion", () => {
    // Vitest runs from the client folder.
    const css = readFileSync(resolve(process.cwd(), "src/index.css"), "utf8");
    expect(css).toMatch(
      /\.rose-edge-fade\s*\{\s*animation-duration: 340ms;\s*animation-timing-function: cubic-bezier\(0, 0, 0\.2, 1\);\s*animation-delay: var\(--rose-fade-delay, 0ms\);\s*animation-fill-mode: forwards;/,
    );
    // Each cue has its own animation, so switching from one to the other restarts the fade.
    expect(css).toMatch(/\.rose-edge-fade-click\s*\{\s*animation-name: rose-edge-fade-click;/);
    expect(css).toMatch(/\.rose-edge-fade-release\s*\{\s*animation-name: rose-edge-fade-release;/);
    expect(UNPLAYABLE_ROSE_FADE_CLICK).toContain("rose-edge-fade-click");
    expect(UNPLAYABLE_ROSE_FADE_RELEASE).toContain("rose-edge-fade-release");
    // Both fades start from the edge itself: change one literal and this names the other.
    const edge = UNPLAYABLE_ROSE_EDGE.replace(/^shadow-\[|\]$/g, "").replaceAll("_", "");
    for (const name of ["click", "release"]) {
      const from = new RegExp(`@keyframes rose-edge-fade-${name}\\s*\\{\\s*from\\s*\\{\\s*box-shadow:([^;]+);`).exec(css);
      expect(from?.[1].replaceAll(" ", "")).toBe(edge);
    }
    expect(css).toMatch(
      /prefers-reduced-motion: reduce\)\s*\{\s*\.rose-edge-fade\s*\{\s*animation: none;/,
    );
  });
});
