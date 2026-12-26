import { describe, expect, it } from "vitest";

import { layoutStyleKey } from "../layoutStyleKey.ts";

const IGNORED = ["transform", "translate", "rotate", "scale", "--corner-grow-cap"] as const;
const BASE = "--player-piles-widget-scale: 1; --corner-hand-reserve: 176px";

describe("layoutStyleKey", () => {
  it("returns an empty key for null, empty or separator-only text", () => {
    expect(layoutStyleKey(null, IGNORED)).toBe("");
    expect(layoutStyleKey("", IGNORED)).toBe("");
    expect(layoutStyleKey(" ; ;; ", IGNORED)).toBe("");
  });

  it("keeps the same key when an ignored declaration is added, changed or removed", () => {
    const base = layoutStyleKey(BASE, IGNORED);
    expect(base).toBe("--player-piles-widget-scale:1;--corner-hand-reserve:176px");
    for (const [name, added, changed] of [
      ["transform", "transform: translate(1px, 2px);", "transform: translate(0px, 0px);"],
      ["translate", "translate: 0 2px;", "translate: 4px 0;"],
      ["rotate", "rotate: 1deg;", "rotate: -3deg;"],
      ["scale", "scale: 1.1;", "scale: 0.9;"],
      ["--corner-grow-cap", "--corner-grow-cap: 1;", "--corner-grow-cap: 1.4;"],
    ] as const) {
      const presentEnd = layoutStyleKey(`${BASE}; ${added}`, IGNORED);
      const presentMiddle = layoutStyleKey(`--player-piles-widget-scale: 1; ${added} --corner-hand-reserve: 176px`, IGNORED);
      expect(presentEnd, `${name} added at the end`).toBe(base);
      expect(presentMiddle, `${name} added in the middle`).toBe(base);
      expect(layoutStyleKey(`${added} ${BASE}`, IGNORED), `${name} added first`).toBe(base);
      expect(layoutStyleKey(`${BASE}; ${changed}`, IGNORED), `${name} changed`).toBe(base);
      // Removed again: the key with the ignored declaration present equals the one without it.
      expect(layoutStyleKey(BASE, IGNORED), `${name} removed`).toBe(presentEnd);
    }
    // Alone, an ignored declaration is the same as no style at all.
    expect(layoutStyleKey("transform: translate(1px, 2px);", IGNORED)).toBe("");
    expect(layoutStyleKey("--corner-grow-cap: 1.2;", IGNORED)).toBe("");
  });

  it("ignores trailing separators and extra whitespace", () => {
    const base = layoutStyleKey(BASE, IGNORED);
    expect(layoutStyleKey(`${BASE};`, IGNORED)).toBe(base);
    expect(layoutStyleKey(`  ${BASE.replace("; ", ";")};  `, IGNORED)).toBe(base);
    expect(layoutStyleKey("  --player-piles-widget-scale :   1 ; --corner-hand-reserve:176px; ", IGNORED)).toBe(base);
    expect(layoutStyleKey("--player-piles-widget-scale:   1;--corner-hand-reserve:176px", IGNORED)).toBe(base);
    expect(layoutStyleKey("font-family: Comic   Sans MS; color: red", IGNORED))
      .toBe(layoutStyleKey("font-family: Comic Sans MS;\ncolor:red", IGNORED));
    // Standard property names are case-insensitive; the key writes them lower-cased.
    expect(layoutStyleKey("COLOR: red; transform: none", IGNORED)).toBe(layoutStyleKey("color:red", IGNORED));
  });

  it("tells apart an order of the kept declarations that changes which one applies", () => {
    expect(layoutStyleKey("padding-left: 30px; padding-inline-start: 0", IGNORED))
      .not.toBe(layoutStyleKey("padding-inline-start: 0; padding-left: 30px", IGNORED));
  });

  it("tells real layout variable changes apart", () => {
    expect(layoutStyleKey("--player-piles-widget-scale: 1", IGNORED))
      .not.toBe(layoutStyleKey("--player-piles-widget-scale: 1.2", IGNORED));
    expect(layoutStyleKey("--corner-hand-reserve: 176px", IGNORED))
      .not.toBe(layoutStyleKey("--corner-hand-reserve: 215px", IGNORED));
  });

  it("ignores only exact names: similar property names and custom-property case still count", () => {
    // Names that merely contain "scale" are not the ignored `scale` property.
    expect(layoutStyleKey("--corner-scale: 1", IGNORED))
      .not.toBe(layoutStyleKey("--corner-scale: 1.2", IGNORED));
    expect(layoutStyleKey("--player-piles-widget-scale: 1", IGNORED))
      .not.toBe(layoutStyleKey("--player-piles-widget-scale: 1.2", IGNORED));
    // A related standard property is not filtered.
    expect(layoutStyleKey("transform-origin: 0 0", IGNORED)).toBe("transform-origin:0 0");
    expect(layoutStyleKey("transform-origin: 0 0", IGNORED))
      .not.toBe(layoutStyleKey("transform-origin: 50% 50%", IGNORED));
    // Custom property names are case-sensitive.
    expect(layoutStyleKey("--Corner-Grow-Cap: 1", IGNORED)).toBe("--Corner-Grow-Cap:1");
    expect(layoutStyleKey("--Corner-Grow-Cap: 1", IGNORED))
      .not.toBe(layoutStyleKey("--Corner-Grow-Cap: 1.2", IGNORED));
  });

  it("does not split a semicolon inside parentheses or quotes", () => {
    const dataUrl = "--x: url(data:image/png;base64,AA); color: red";
    expect(layoutStyleKey(dataUrl, IGNORED)).toBe("--x:url(data:image/png;base64,AA);color:red");
    expect(layoutStyleKey(dataUrl, IGNORED))
      .not.toBe(layoutStyleKey("--x: url(data:image/png;base64,BB); color: red", IGNORED));
    expect(layoutStyleKey("--x: url(data:image/png;base64,AA); transform: none", IGNORED))
      .toBe(layoutStyleKey("--x: url(data:image/png;base64,AA)", IGNORED));

    const doubleQuoted = 'content: "a;b"; color: red';
    expect(layoutStyleKey(doubleQuoted, IGNORED)).toBe('content:"a;b";color:red');
    expect(layoutStyleKey(doubleQuoted, IGNORED))
      .not.toBe(layoutStyleKey('content: "a;c"; color: red', IGNORED));
    expect(layoutStyleKey("content: 'a;b'; color: red", IGNORED)).toBe("content:'a;b';color:red");
    // An escaped quote does not end the string.
    expect(layoutStyleKey('content: "a\\";b"; color: red', IGNORED)).toBe('content:"a\\";b";color:red');
  });
});
