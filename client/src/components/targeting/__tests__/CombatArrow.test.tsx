import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { ArrowHeadMarker, CombatArrow, type CombatArrowProps } from "../CombatArrow.tsx";
import {
  ARROW_BLOCKED_DASH,
  ARROW_FLOW_DASH,
  ARROW_HEAD_MARKER_HEIGHT,
  ARROW_HEAD_MARKER_WIDTH,
  ARROW_HEAD_PATH,
  ARROW_HEAD_REF_X,
  ARROW_HEAD_TIP_PROJECTION,
} from "../arrowVisuals.ts";

const BASE: CombatArrowProps = {
  arrowKey: "100->p2",
  d: "M 0 0 Q 5 5 10 0",
  tone: "attack",
  markerId: "attack-head",
  concerning: true,
  minimal: false,
  reducedMotion: false,
};

function renderArrow(overrides: Partial<CombatArrowProps> = {}): HTMLElement {
  const { container } = render(
    <svg>
      <defs>
        <ArrowHeadMarker id="attack-head" color="#fb923c" />
      </defs>
      <CombatArrow {...BASE} {...overrides} />
    </svg>,
  );
  return container;
}

afterEach(cleanup);

describe("CombatArrow", () => {
  it("draws a concerning attack in orange at 6px, fully opaque, over a softer dark under-stroke", () => {
    const container = renderArrow();
    const line = container.querySelector("[data-arrow-line]");
    const under = container.querySelector("[data-arrow-under]");

    expect(line).toHaveAttribute("stroke", "#fb923c");
    expect(line).toHaveAttribute("stroke-width", "2.5");
    expect(line).toHaveAttribute("opacity", "1");
    expect(line).toHaveAttribute("marker-end", "url(#attack-head)");
    expect(line?.getAttribute("style")).toContain("drop-shadow");

    expect(under).toHaveAttribute("stroke", "#000");
    expect(under).toHaveAttribute("stroke-width", "4.5");
    expect(under).toHaveAttribute("opacity", "0.65");
    // Only the foreground line carries the head: on the wider under-stroke the
    // same marker would draw a head too large.
    expect(under).not.toHaveAttribute("marker-end");

    expect(container.querySelector("marker path")).toHaveAttribute("d", ARROW_HEAD_PATH);
    expect(container.querySelector("[data-arrow-flow]")).toHaveAttribute(
      "stroke-dasharray",
      ARROW_FLOW_DASH,
    );
  });

  it("keeps an arrow that does not concern the viewer quiet: 4px, no glow, no flow", () => {
    const container = renderArrow({ concerning: false, tone: "block" });
    const line = container.querySelector("[data-arrow-line]");
    const under = container.querySelector("[data-arrow-under]");

    expect(line).toHaveAttribute("stroke", "#38bdf8");
    expect(line).toHaveAttribute("stroke-width", "2");
    expect(line).toHaveAttribute("opacity", "1");
    expect(under).toHaveAttribute("stroke-width", "4");
    expect(line?.getAttribute("style")).toBeNull();
    expect(container.querySelector("[data-arrow-flow]")).toBeNull();
  });

  it("dashes a blocked attack at the approved pattern and 60% line opacity", () => {
    const container = renderArrow({ blocked: true });
    const line = container.querySelector("[data-arrow-line]");
    const under = container.querySelector("[data-arrow-under]");

    expect(line).toHaveAttribute("stroke-dasharray", ARROW_BLOCKED_DASH);
    expect(line).toHaveAttribute("opacity", "0.6");
    expect(under).toHaveAttribute("stroke-dasharray", ARROW_BLOCKED_DASH);
  });

  it("steps an unattached arrow back to 30%, smoothly unless motion is off", () => {
    const arrow = renderArrow({ dimmed: true }).querySelector("[data-arrow-key]");
    expect(arrow).toHaveAttribute("opacity", "0.3");
    expect(arrow).toHaveClass("combat-arrow-step-back");

    const still = renderArrow({ dimmed: true, reducedMotion: true }).querySelector("[data-arrow-key]");
    expect(still).toHaveAttribute("opacity", "0.3");
    expect(still).not.toHaveClass("combat-arrow-step-back");
  });

  it("keeps the blocked assignment readable while the head sits on the growing line", () => {
    const container = renderArrow({ growing: true, blocked: true });
    const assignment = container.querySelector("[data-arrow-assignment]");
    expect(assignment).toHaveAttribute("stroke-dasharray", ARROW_BLOCKED_DASH);
    expect(assignment).not.toHaveAttribute("data-arrow-grow");
    expect(assignment).not.toHaveAttribute("marker-end");
    const line = container.querySelector("[data-arrow-line]");
    const under = container.querySelector("[data-arrow-under]");

    expect(line).toHaveAttribute("marker-end", "url(#attack-head)");
    expect(line).toHaveAttribute("opacity", "0.6");
    expect(under).not.toHaveAttribute("marker-end");
    expect(line).toHaveAttribute("pathLength", "1");
    expect(line).toHaveAttribute("stroke-dasharray", "1");
    expect(container.querySelector("[data-arrow-flow]")).toBeNull();
  });

  it("scales the arrowhead marker with the stroke at 6x the stroke across", () => {
    const container = renderArrow();
    const marker = container.querySelector("marker");
    expect(marker).toHaveAttribute("markerUnits", "strokeWidth");
    // Widths are in stroke widths, so the filled head grows with the line.
    const headAcrossStrokes = Number(marker?.getAttribute("markerHeight"));
    expect(headAcrossStrokes).toBe(ARROW_HEAD_MARKER_HEIGHT);
    expect(headAcrossStrokes).toBe(6);
    expect(ARROW_HEAD_MARKER_WIDTH).toBeGreaterThan(Number(marker?.getAttribute("refX")));
    expect(container.querySelector("marker path")).toHaveAttribute("fill", "#fb923c");
    expect(container.querySelector("marker path")).toHaveAttribute("opacity", "1");
  });

  it("joins the stem into the head behind the tip and projects the tip past the round cap", () => {
    // Path vertices: back top, tip, back bottom, notch. The stem ends at the
    // marker reference point, which must be ahead of the notch (no gap at the
    // join) and behind the tip (the point stays pointed).
    const numbers = ARROW_HEAD_PATH.match(/-?\d+(?:\.\d+)?/g)?.map(Number) ?? [];
    const tipX = numbers[2];
    const notchX = numbers[6];
    expect(notchX).toBeLessThan(ARROW_HEAD_REF_X);
    expect(ARROW_HEAD_REF_X).toBeLessThan(tipX);
    expect(ARROW_HEAD_TIP_PROJECTION).toBeCloseTo(tipX - ARROW_HEAD_REF_X, 6);
  });

  it("scales the stroke, edge and head with the screen scale", () => {
    const container = renderArrow({ scale: 2 });
    const line = container.querySelector("[data-arrow-line]");
    const under = container.querySelector("[data-arrow-under]");
    expect(line).toHaveAttribute("stroke-width", "5");
    expect(under).toHaveAttribute("stroke-width", "9");
    expect(container.querySelector("marker")).toHaveAttribute("markerUnits", "strokeWidth");
  });

  it("drops glow and flow at minimal quality, and flow under reduced motion", () => {
    const minimal = renderArrow({ minimal: true });
    expect(minimal.querySelector("[data-arrow-line]")?.getAttribute("style")).toBeNull();
    expect(minimal.querySelector("[data-arrow-flow]")).toBeNull();
    cleanup();

    const reduced = renderArrow({ reducedMotion: true });
    expect(reduced.querySelector("[data-arrow-flow]")).toBeNull();
  });

  it("draws the finished arrow at once under reduced motion, even while growth is queued", () => {
    const container = renderArrow({ reducedMotion: true, growing: true, blocked: true });
    const line = container.querySelector("[data-arrow-line]");
    const under = container.querySelector("[data-arrow-under]");
    expect(container.querySelector("[data-arrow-assignment]")).toBeNull();
    expect(line).toHaveAttribute("marker-end", "url(#attack-head)");
    expect(line).toHaveAttribute("stroke-dasharray", ARROW_BLOCKED_DASH);
    expect(line).not.toHaveAttribute("pathLength");
    expect(under).not.toHaveAttribute("pathLength");
  });
});
