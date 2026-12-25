import { readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// Dividing a length by a length (calc(100dvh / 768px)) is understood only by recent browsers. The others drop every
// declaration that uses the result, so a whole part of the screen loses its sizes. Write tan(atan2(a, b)) instead, with
// both lengths in one unit: Firefox 152 and older refuse atan2(100dvh, 768px). A screen length gets to px through a
// registered property:
//   @property --screen-height { syntax: "<length>"; inherits: true; initial-value: 0px; }
//   :root { --screen-height: 100dvh; }        then  tan(atan2(var(--screen-height), 768px))
const SRC = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const LENGTH = "(px|r?em|ex|ch|vw|vh|vmin|vmax|[sld]v[wh]|cq[whib]|cqmin|cqmax|pt|cm|mm|in)";
/** A "/" whose divisor is a length. Unitless, angle and percentage divisors are left alone. */
const BY_LENGTH = new RegExp(`/[\\s_(]*-?(?:\\d*\\.)?\\d+${LENGTH}(?![a-z])`, "gi");
// In a Tailwind arbitrary value "_" stands for a space, so it may stand before a number or a function.
const LITERAL = new RegExp(`(?<![A-Za-z0-9.])(?<![A-Za-z0-9]-)(?:\\d*\\.)?\\d+${LENGTH}(?![a-z])`, "gi");

// Function names and units are read in either case, as CSS reads them. The names of custom properties keep theirs.
/** The source with its CSS comments blanked out. */
const withoutComments = (source: string) =>
  source.replace(/\/\*[\s\S]*?\*\//g, (comment) => comment.replace(/[^\n]/g, " "));

/** What stands between the brackets of each call of `name`, and where it starts. A call may span lines. */
function calls(source: string, name: string): { start: number; inside: string }[] {
  return Array.from(source.matchAll(new RegExp(`(?<![A-Za-z0-9.])(?:${name})\\(`, "gi")), (match) => {
    const start = match.index + match[0].length;
    let end = start;
    for (let depth = 1; end < source.length; end++) {
      depth += source[end] === "(" ? 1 : source[end] === ")" ? -1 : 0;
      if (depth === 0) break;
    }
    return { start, inside: source.slice(start, end) };
  });
}

/** The registered <length> properties: their value is in px wherever it is used. Browsers ignore a registration that
 *  lacks a true or false `inherits` or an `initial-value` in a fixed unit; this check accepts px alone. */
function registeredLengths(source: string): Set<string> {
  return new Set(Array.from(withoutComments(source).matchAll(/@property\s+(--[\w-]+)\s*\{(?=[^}]*inherits:\s*(?:true|false)\s*[;}])(?=[^}]*initial-value:\s*-?[\d.]+px\s*[;}])[^}]*syntax:\s*["']<length>["']/g), (match) => match[1]));
}

/** The units one side of atan2() arrives in. A property that is not registered keeps the unit it was written in. */
function units(side: string, registered: Set<string>): string[] {
  const variables = Array.from(side.matchAll(/var\(\s*(--[\w-]+)/gi), (match) => (registered.has(match[1]) ? "px" : match[1]));
  return [...Array.from(side.matchAll(LITERAL), (match) => match[1].toLowerCase()), ...variables];
}

function refused(source: string, registered = registeredLengths(source)): string[] {
  const code = withoutComments(source);
  const at: number[] = [];
  for (const { start, inside } of calls(code, "calc|clamp|min|max")) {
    for (const match of inside.matchAll(BY_LENGTH)) at.push(start + match.index);
  }
  for (const { start, inside } of calls(code, "atan2")) {
    let depth = 0;
    const comma = Array.from(inside).findIndex((char) => {
      depth += char === "(" ? 1 : char === ")" ? -1 : 0;
      return char === "," && depth === 0;
    });
    const sides = [inside.slice(0, comma), inside.slice(comma + 1)].map((side) => units(side, registered));
    if (comma >= 0 && sides.every((side) => side.length > 0) && new Set(sides.flat()).size > 1) at.push(start);
  }
  const lines = source.split("\n");
  return Array.from(new Set(at.map((offset) => code.slice(0, offset).split("\n").length)))
    .map((line) => `${line}: ${lines[line - 1].trim()}`);
}

describe("CSS sizes", () => {
  it("finds a length divided by a length, on one line or several", () => {
    expect(refused("--k: clamp(1, calc(100dvh / 768px), 2.9);")).toHaveLength(1);
    expect(refused("--k: clamp(1, calc(100dvh\n  / 768px), 2.9);")).toHaveLength(1);
    expect(refused("--k: calc(100dvh /\n  768px);")).toHaveLength(1);
    expect(refused("w-[calc(100vw_/_2rem)]")).toHaveLength(1);
    expect(refused("grid-cols-[1fr_calc(100vw/2rem)]")).toHaveLength(1);
    expect(refused("--k: CLAMP(1, CALC(100dvh / 768PX), 2.9);")).toHaveLength(1);
  });

  it("leaves a slash outside a sum, and a division by a number, alone", () => {
    expect(refused("width: calc(100dvh / 3); border-radius: 10px / 20px;")).toEqual([]);
    expect(refused("border-radius: calc(10px + 2px) / 20px;")).toEqual([]);
    expect(refused("Math.max(a, // 44px\n  b)")).toEqual([]);
  });

  it("finds two units in one atan2()", () => {
    const registered = new Set(["--screen"]);
    expect(refused("--k: tan(atan2(100dvh, 768px));", registered)).toHaveLength(1);
    expect(refused("[--k:tan(atan2(100dvh,_768px))]", registered)).toHaveLength(1);
    expect(refused("--k: tan(atan2(100dvh, -768px));", registered)).toHaveLength(1);
    expect(refused("--k: tan(atan2(var(--unregistered), 768px));", registered)).toHaveLength(1);
    expect(refused("--k: tan(ATAN2(100dvh, 768px));", registered)).toHaveLength(1);
    expect(refused("--k: tan(atan2(var(--screen), 768px));", registered)).toEqual([]);
    expect(refused("--k: tan(atan2(790px, 768px));", registered)).toEqual([]);
    expect(refused("Math.atan2(height, width); atan2(${width}, ${height})", registered)).toEqual([]);
  });

  it("counts a registered length as px only while its registration is active", () => {
    const registration = '@property --screen { syntax: "<length>"; inherits: true; initial-value: 0px; }';
    const use = ":root { --k: tan(atan2(var(--screen), 768px)); }";
    expect(refused(`${registration}\n${use}`)).toEqual([]);
    expect(refused(`/* ${registration} */\n${use}`)).toHaveLength(1);
    expect(refused(`${registration.replace("--screen", "--SCREEN")}\n${use}`)).toHaveLength(1);
    expect(refused(`${registration.replace("initial-value: 0px;", "")}\n${use}`)).toHaveLength(1);
    expect(refused(`${registration.replace("0px", "1em")}\n${use}`)).toHaveLength(1);
    expect(refused(`${registration.replace("true", "inherit")}\n${use}`)).toHaveLength(1);
    expect(refused(use.replace("var", "VAR"))).toHaveLength(1);
  });

  it("checks client/src for unsupported CSS math patterns", () => {
    const files = readdirSync(SRC, { recursive: true, encoding: "utf8" })
      .filter((file) => /\.(css|tsx?)$/.test(file) && !/__tests__|\.test\./.test(file))
      .map((file) => ({ file, source: readFileSync(resolve(SRC, file), "utf8") }));
    const registered = new Set(files.flatMap(({ source }) => Array.from(registeredLengths(source))));
    expect(files.flatMap(({ file, source }) => refused(source, registered).map((line) => `${file}:${line}`))).toEqual([]);
  });
});
