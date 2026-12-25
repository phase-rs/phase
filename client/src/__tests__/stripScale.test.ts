import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8").replace(/\/\*[\s\S]*?\*\//g, "");

describe("index.css scale factors", () => {
  it("takes the strip's scale from the viewport height without typed division", () => {
    const scales = [...css.matchAll(/--k:\s*([^;]+);/g)].map((match) => match[1]);
    const measured = scales.filter((value) => value.includes("dvh"));
    expect(measured.length).toBeGreaterThan(0);
    for (const value of measured) expect(value).toMatch(/tan\(atan2\(100dvh, \d+px\)\)/);
  });

  // `calc(100dvh / 768px)` needs CSS typed arithmetic. Where it is missing, every
  // size built on the result is invalid: the player's avatar covered the board.
  it("never divides by a length", () => {
    expect(css.match(/\/\s*[\d.]+(?:px|r?em|[dsl]?v(?:h|w|min|max|b|i)|cq(?:h|w|b|i|min|max))\b/g) ?? []).toEqual([]);
  });
});
