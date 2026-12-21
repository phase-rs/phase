import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import type { Keyword } from "../../../adapter/types";
import { KeywordMarker } from "../../board/KeywordMarker";
import { KeywordIcon } from "../KeywordIcon";

const redProtection: Keyword = { Protection: { Color: "Red" } };
const whiteProtection: Keyword = { Protection: { Color: "White" } };
const blueProtection: Keyword = { Protection: { Color: "Blue" } };
const artifactProtection: Keyword = { Protection: { CardType: "artifacts" } };
const wardTwo: Keyword = { Ward: { type: "Mana", data: { type: "Cost", shards: [], generic: 2 } } };

afterEach(cleanup);

describe("keyword quality drawings", () => {
  it("fills the quality shape with a color and has no corner badge", () => {
    const { container } = render(<KeywordIcon keyword={redProtection} />);
    const icon = container.querySelector("[data-keyword-icon]")!;
    expect(icon).toHaveAttribute("aria-hidden", "true");
    expect(icon.querySelector("span.absolute")).toBeNull();
    const paths = icon.querySelectorAll("svg path");
    expect(paths).toHaveLength(2);
    expect(paths[0]).toHaveAttribute("fill", "#d3202a");
    expect(paths[1]).toHaveAttribute("fill", "#ffffff");
  });

  it("draws White's center disc as its own outlined shape after the rays", () => {
    const { container } = render(<KeywordIcon keyword={whiteProtection} />);
    const paths = container.querySelectorAll("[data-keyword-icon] svg path");
    expect(paths).toHaveLength(3);
    expect(paths[1]).not.toHaveAttribute("stroke");
    expect(paths[2]).toHaveAttribute("fill", "#1a1718");
    expect(paths[2]).toHaveAttribute("stroke", "#f8f6d8");
    expect(paths[2]).toHaveAttribute("stroke-width", "1");
    expect(paths[2]).toHaveAttribute("paint-order", "stroke");
  });

  it("draws no disc for Blue", () => {
    const { container } = render(<KeywordIcon keyword={blueProtection} />);
    const paths = container.querySelectorAll("[data-keyword-icon] svg path");
    expect(paths).toHaveLength(2);
  });

  it("outlines the quality shape with a white symbol for non-color qualities", () => {
    const { container } = render(<KeywordIcon keyword={artifactProtection} />);
    const icon = container.querySelector("[data-keyword-icon]")!;
    expect(icon.querySelector("span.absolute")).toBeNull();
    const paths = icon.querySelectorAll("svg path");
    expect(paths[0]).toHaveAttribute("fill", "none");
    expect(paths[0]).toHaveAttribute("stroke", "currentColor");
    expect(paths[1]).toHaveAttribute("fill", "currentColor");
  });

  it("keeps the corner badge for Ward, Landwalk, and undrawn Protection qualities", () => {
    for (const keyword of [
      wardTwo,
      { Landwalk: "Island" } satisfies Keyword,
      { Protection: { Quality: "monocolored" } } satisfies Keyword,
    ]) {
      const { container, unmount } = render(<KeywordIcon keyword={keyword} />);
      expect(container.querySelector("span.absolute"), JSON.stringify(keyword)).not.toBeNull();
      unmount();
    }
  });

  it("draws the quality on both the circle and the diamond marker", () => {
    for (const diamond of [false, true]) {
      const { container, unmount } = render(<KeywordMarker keyword={redProtection} diamond={diamond} />);
      expect(container.querySelector("[data-marker-shape]")).toHaveAttribute("data-marker-shape", diamond ? "diamond" : "circle");
      const icon = container.querySelector("[data-keyword-icon]");
      expect(icon?.querySelector("span.absolute")).toBeNull();
      expect(icon?.querySelector("svg path")).toHaveAttribute("fill", "#d3202a");
      unmount();
    }
  });
});
