import { readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// Dividing a length by a length (calc(100dvh / 768px)) is understood only by recent browsers. The others drop every
// declaration that uses the result, so a whole part of the screen loses its sizes. Write tan(atan2(a, b)) instead.
const SRC = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const LENGTH = "(?:px|r?em|ex|ch|vw|vh|vmin|vmax|[sld]v[wh]|cq[whib]|cqmin|cqmax|pt|cm|mm|in)";
/** A "/" whose divisor is a length. Unitless, angle and percentage divisors are left alone. */
const BY_LENGTH = new RegExp(`(?:calc|clamp|min|max)\\([^;{}"'\`]*?/[\\s_]*-?(?:\\d*\\.)?\\d+${LENGTH}(?![a-z])`);

function lengthDivisions(source: string): string[] {
  return source.replace(/\/\*[\s\S]*?\*\//g, (comment) => comment.replace(/[^\n]/g, " "))
    .split("\n").flatMap((line, index) => (BY_LENGTH.test(line) ? [`${index + 1}: ${line.trim()}`] : []));
}

describe("CSS sizes", () => {
  it("finds a length divided by a length, and nothing else", () => {
    expect(lengthDivisions("--k: clamp(1, calc(100dvh / 768px), 2.9);")).toHaveLength(1);
    expect(lengthDivisions("w-[calc(100vw_/_2rem)]")).toHaveLength(1);
    expect(lengthDivisions("width: calc(100dvh / 3); border-radius: 10px / 20px; --k: tan(atan2(100dvh, 768px));")).toEqual([]);
  });

  it("divides no length by a length anywhere in the client", () => {
    const found = readdirSync(SRC, { recursive: true, encoding: "utf8" })
      .filter((file) => /\.(css|tsx?)$/.test(file) && !/__tests__|\.test\./.test(file))
      .flatMap((file) => lengthDivisions(readFileSync(resolve(SRC, file), "utf8")).map((line) => `${file}:${line}`));
    expect(found).toEqual([]);
  });
});
