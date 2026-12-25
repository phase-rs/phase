import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import type { Keyword } from "../../../adapter/types";
import { KeywordMarker } from "../../board/KeywordMarker";
import { KEYWORD_QUALITY_BASE_SHAPES } from "../keywordQualityArt";
import { MARKER_ART } from "../markerArt";

const redProtection: Keyword = { Protection: { Color: "Red" } };
const whiteProtection: Keyword = { Protection: { Color: "White" } };
const blueProtection: Keyword = { Protection: { Color: "Blue" } };
const artifactProtection: Keyword = { Protection: { CardType: "artifacts" } };
const wardTwo: Keyword = { Ward: { type: "Mana", data: { type: "Cost", shards: [], generic: 2 } } };

afterEach(cleanup);

describe("keyword quality drawings", () => {
  it("fills the quality shape with a color and has no corner badge", () => {
    const { container } = render(<KeywordMarker keyword={redProtection} diamond={false} />);
    const icon = container.querySelector("[data-keyword-icon]")!;
    expect(icon).toHaveAttribute("aria-hidden", "true");
    expect(container.querySelector("span.absolute")).toBeNull();
    const paths = icon.querySelectorAll("svg path");
    expect(paths).toHaveLength(2);
    expect(paths[0]).toHaveAttribute("fill", "#d3202a");
    expect(paths[1]).toHaveAttribute("fill", "#ffffff");
  });

  it("draws White's center disc as its own outlined shape after the rays", () => {
    const { container } = render(<KeywordMarker keyword={whiteProtection} diamond={false} />);
    const paths = container.querySelectorAll("[data-keyword-icon] svg path");
    expect(paths).toHaveLength(3);
    expect(paths[1]).not.toHaveAttribute("stroke");
    expect(paths[2]).toHaveAttribute("fill", "#1a1718");
    expect(paths[2]).toHaveAttribute("stroke", "#f8f6d8");
    expect(paths[2]).toHaveAttribute("stroke-width", "1");
    expect(paths[2]).toHaveAttribute("paint-order", "stroke");
  });

  it("draws no disc for Blue", () => {
    const { container } = render(<KeywordMarker keyword={blueProtection} diamond={false} />);
    const paths = container.querySelectorAll("[data-keyword-icon] svg path");
    expect(paths).toHaveLength(2);
  });

  it("outlines the quality shape with a white symbol for non-color qualities", () => {
    const { container } = render(<KeywordMarker keyword={artifactProtection} diamond={false} />);
    const icon = container.querySelector("[data-keyword-icon]")!;
    expect(container.querySelector("span.absolute")).toBeNull();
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
      const { container, unmount } = render(<KeywordMarker keyword={keyword} diamond={false} />);
      expect(container.querySelector("span.absolute"), JSON.stringify(keyword)).not.toBeNull();
      unmount();
    }
  });

  it("draws the quality on both the circle and the diamond marker", () => {
    for (const diamond of [false, true]) {
      const { container, unmount } = render(<KeywordMarker keyword={redProtection} diamond={diamond} />);
      expect(container.querySelector("[data-marker-shape]")).toHaveAttribute("data-marker-shape", diamond ? "diamond" : "circle");
      const icon = container.querySelector("[data-keyword-icon]");
      expect(container.querySelector("span.absolute")).toBeNull();
      expect(icon?.querySelector("svg path")).toHaveAttribute("fill", "#d3202a");
      unmount();
    }
  });

  it("draws Baneslayer Angel's two creature-type protections as the plain shield with their letters", () => {
    const [demons, dragons] = ["demons", "dragons"].map((type) => {
      const { container, unmount } = render(<KeywordMarker keyword={{ Protection: { CardType: type } }} diamond={false} />);
      const marker = {
        badge: container.querySelector("span.absolute")?.textContent,
        drawing: container.querySelector("[data-keyword-icon] path")?.getAttribute("d"),
      };
      unmount();
      return marker;
    });
    expect(demons.badge).toBe("de");
    expect(dragons.badge).toBe("dr");
    // The plain protection shield, not a quality drawing.
    expect([demons.drawing, dragons.drawing]).toEqual([MARKER_ART.Protection.path, MARKER_ART.Protection.path]);
  });

  it("draws the centring moves of a plain icon and of a symbol in the hexagon", () => {
    for (const [keyword, path, transform] of [
      ["Flying", "[data-keyword-icon] svg > path", "translate(-0.5 1.05)"],
      [{ HexproofFrom: { type: "Color", data: "Red" } }, "[data-keyword-icon] svg > g", "translate(0 0.7)"],
    ] as const) {
      const { container, unmount } = render(<KeywordMarker keyword={keyword} diamond={false} />);
      expect(container.querySelector(path)).toHaveAttribute("transform", transform);
      unmount();
    }
  });

  it("moves a granted plain drawing by its diamond offset and a printed one by its ordinary offset", () => {
    for (const [diamond, transform] of [[true, "translate(0 -0.01)"], [false, "translate(0 -2)"]] as const) {
      const { container, unmount } = render(<KeywordMarker keyword="Dethrone" diamond={diamond} />);
      expect(container.querySelector("[data-keyword-icon] svg > path")).toHaveAttribute("transform", transform);
      unmount();
    }
  });

  it("lets a wide outline or a lowered shield reach past the art box, which would cut it off", () => {
    for (const [keyword, diamond, overflow] of [
      [artifactProtection, false, "visible"], [artifactProtection, true, "visible"],
      [redProtection, false, null], [{ Protection: { Color: "Black" } }, true, "visible"], ["Flying", true, null],
    ] as const) {
      const { container, unmount } = render(<KeywordMarker keyword={keyword} diamond={diamond} />);
      expect(container.querySelector("[data-keyword-icon] svg")!.getAttribute("overflow"), JSON.stringify(keyword)).toBe(overflow);
      unmount();
    }
  });

  it("draws a shield for protection and a hexagon for hexproof", () => {
    const outline = (keyword: Keyword) => {
      const { container, unmount } = render(<KeywordMarker keyword={keyword} diamond={false} />);
      const d = container.querySelector("[data-keyword-icon] svg path")?.getAttribute("d");
      unmount();
      return d;
    };
    // Garruk's Harbinger: "Hexproof from black". White Knight: "First strike, protection from black".
    const hexproof = outline({ HexproofFrom: { type: "Color", data: "Black" } });
    const protection = outline({ Protection: { Color: "Black" } });
    expect(protection).toBe(KEYWORD_QUALITY_BASE_SHAPES.Protection);
    expect(hexproof).toBe(KEYWORD_QUALITY_BASE_SHAPES.HexproofFrom);
    expect(hexproof).not.toBe(protection);
  });

  // No printed card grants an outlined hexagon, so the rendered markers are measured here.
  it.each<[string, Keyword]>([
    ["outlined shield", artifactProtection],
    ["outlined hexagon", { HexproofFrom: { type: "CardType", data: "artifacts" } }],
    ["filled shield", { Protection: { Color: "Black" } }],
    ["filled hexagon", { HexproofFrom: { type: "Color", data: "Black" } }],
  ])("keeps the %s inside the gold diamond", (_name, keyword) => {
    const { container } = render(<KeywordMarker keyword={keyword} diamond />);
    const transform = container.querySelector("[data-keyword-icon] svg > g")?.getAttribute("transform");
    const [, cy = 12, scale = 1] = transform?.match(/translate\(12 ([\d.]+)\) scale\(([\d.]+)\)/)?.map(Number) ?? [];
    const path = container.querySelector("[data-keyword-icon] svg path")!;
    const halfStroke = Number(path.getAttribute("stroke-width")) / 2 * scale;
    // Walk the outline and take its furthest point from the middle, measured toward the diamond's sides.
    let x = 0, y = 0, reach = 0;
    const visit = (px: number, py: number) => {
      reach = Math.max(reach, Math.abs(scale * (px - 12)) + Math.abs(cy - 12 + scale * (py - 12)));
    };
    for (const [, command, rest] of path.getAttribute("d")!.matchAll(/([MLQVZ])([^MLQVZ]*)/g)) {
      const v = rest.trim().split(/\s+/).filter(Boolean).map(Number);
      if (command === "Q") {
        for (let k = 0; k < v.length; k += 4) {
          for (let t = 0; t <= 1; t += 0.01) {
            visit((1 - t) ** 2 * x + 2 * t * (1 - t) * v[k] + t * t * v[k + 2], (1 - t) ** 2 * y + 2 * t * (1 - t) * v[k + 1] + t * t * v[k + 3]);
          }
          x = v[k + 2]; y = v[k + 3];
        }
      } else if (command === "V") {
        for (const value of v) visit(x, y = value);
      } else {
        for (let k = 0; k < v.length; k += 2) visit(x = v[k], y = v[k + 1]);
      }
    }
    // The gold line's inner edge, 15 - sqrt(2) marker units from the centre, on the art grid.
    expect(reach + halfStroke * Math.SQRT2).toBeLessThan((15 - Math.SQRT2) * 24 / 21.76);
  });

  it("shrinks a quality drawing only in the diamond", () => {
    for (const [keyword, diamond] of [
      [artifactProtection, false], [artifactProtection, true], [redProtection, false], [redProtection, true],
    ] as const) {
      const { container, unmount } = render(<KeywordMarker keyword={keyword} diamond={diamond} />);
      expect(container.querySelector('[data-keyword-icon] g[transform*="scale"]') !== null, JSON.stringify(keyword)).toBe(diamond);
      unmount();
    }
  });
});
