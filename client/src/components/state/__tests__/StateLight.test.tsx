import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { StateLight } from "../StateLight.tsx";

// Resolved from this file's path: Vite rewrites `new URL("<relative>", import.meta.url)`
// to a root-relative URL, which readFileSync cannot open.
const STYLESHEET = readFileSync(
  resolve(dirname(fileURLToPath(import.meta.url)), "../../../index.css"),
  "utf8",
);

/** Whitespace-normalized declarations for an exact selector. */
function declarationsOf(selector: string): Map<string, string>[] {
  const css = STYLESHEET.replace(/\/\*[\s\S]*?\*\//g, "");
  return [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter((rule) => rule[1].trim() === selector)
    .map((rule) => new Map(
      rule[2].split(";").flatMap((declaration) => {
        const colon = declaration.indexOf(":");
        return colon > 0
          ? [[
            declaration.slice(0, colon).trim(),
            declaration.slice(colon + 1).trim().replace(/\s+/g, " "),
          ] as const]
          : [];
      }),
    ));
}

function declarations(selector: string): Map<string, string> {
  const rules = declarationsOf(selector);
  if (rules.length === 0) throw new Error(`missing rule: ${selector}`);
  return rules[0];
}

/** Every rule with this exact selector that sets `property` must set it to
 *  `expected`: a later override further down the sheet cannot change what the
 *  replay board falls back to unseen. */
function everyRuleSets(selector: string, property: string, expected: string) {
  const values = declarationsOf(selector).flatMap((rule) => (rule.has(property) ? [rule.get(property)!] : []));
  expect(values.length).toBeGreaterThan(0);
  for (const value of values) expect(value).toBe(expected);
}

describe("StateLight", () => {
  afterEach(cleanup);

  it("stays mounted when the light clears, keeping the rose tone for the fade", () => {
    const { container, rerender } = render(<StateLight tone="rose" side="top" act="them" />);
    const wash = container.querySelector(".state-light")!;
    expect(wash).toHaveAttribute("data-state-lit", "true");

    rerender(<StateLight tone={null} side="top" act="them" />);
    expect(container.querySelector(".state-light")).toBe(wash);
    expect(wash).toHaveAttribute("data-state-lit", "false");
    expect(wash).toHaveAttribute("data-state-tone", "rose");
    expect(wash).toHaveAttribute("data-state-side", "top");
  });

  it("cross-fades a direct actor change without recoloring the outgoing wash", () => {
    const { container, rerender } = render(<StateLight tone="emerald" side="bottom" act="me" />);
    const outgoing = container.querySelector('[data-state-lit="true"]');
    const incoming = container.querySelector('[data-state-tone="rose"]');
    expect(incoming).toHaveAttribute("data-state-lit", "false");
    rerender(<StateLight tone="rose" side="top" act="them" />);
    expect(outgoing).toHaveAttribute("data-state-lit", "false");
    expect(outgoing).toHaveAttribute("data-state-tone", "emerald");
    expect(outgoing).toHaveAttribute("data-state-side", "bottom");
    expect(incoming).toHaveAttribute("data-state-lit", "true");
    expect(incoming).toHaveAttribute("data-state-side", "top");
  });

  it("fades every tone in over 0.9s and out over 0.35s at the softer strength", () => {
    const base = declarations(".state-light");
    expect(base.get("opacity")).toBe("0");
    expect(base.get("--state-wash")).toBeUndefined();
    expect(base.get("background")).toContain("var(--state-wash, 18%)");
    expect(base.get("background")).toContain("rgb(2 6 23 / 0.25) 45%");
    expect(base.get("transition")).toBe(
      "opacity 0.35s ease, transform 0.55s cubic-bezier(0.3, 0.8, 0.3, 1), background 0.4s",
    );

    const lit = declarations('.state-light[data-state-lit="true"]');
    expect(lit.get("opacity")).toBe("1");
    expect(lit.get("transition-duration")).toBe("0.9s, 0.55s, 0.4s");

    expect(declarationsOf('.state-light[data-state-tone="rose"]')).toHaveLength(0);
    expect(declarationsOf('.state-light[data-state-tone="amber"]')).toHaveLength(0);
    const emerald = declarations('.state-light[data-state-tone="emerald"]');
    expect(emerald.get("background")).toContain("var(--state-who) 30%");
    expect(emerald.get("background")).toContain("rgb(2 20 14 / 0.3) 45%");
    expect(
      declarations('.state-light[data-state-tone="emerald"][data-state-lit="true"]')
        .get("animation"),
    ).toContain("state-light-breathe");
  });

  it("draws no edge line and no skirt: the fade itself reaches the screen's bottom", () => {
    const css = STYLESHEET.replace(/\/\*[\s\S]*?\*\//g, "");
    const generated = [...css.matchAll(/([^{}]+)\{[^{}]*\}/g)]
      .map((rule) => rule[1].trim())
      .filter((selector) => selector.includes(".state-light") && /::?(before|after)\b/.test(selector));
    expect(generated).toEqual([]);
    // The local seat's wash grows by the room under the board row, which the
    // page publishes, so it ends at the screen's bottom edge.
    const bottom = declarations('.state-light[data-state-side="bottom"]');
    // Where nothing publishes it (the replay board), amber and rose keep their
    // old 8% below the board.
    expect(bottom.get("bottom")).toBe("calc(0px - var(--wash-below, 8%))");
    expect(bottom.get("height")).toBe("calc(50% + var(--wash-below, 8%))");
    const emerald = declarations('.state-light[data-state-tone="emerald"][data-state-side="bottom"]');
    expect(emerald.get("bottom")).toBe("calc(0px - var(--wash-below, 0px))");
    expect(emerald.get("height")).toBe("calc(58% + var(--wash-below, 0px))");
    // No later rule for the same selector may change those fallbacks.
    const bottomSelector = '.state-light[data-state-side="bottom"]';
    const unquoted = (selector: string) => selector.replace(/["'\s]/g, "");
    everyRuleSets(bottomSelector, "bottom", "calc(0px - var(--wash-below, 8%))");
    everyRuleSets(bottomSelector, "height", "calc(50% + var(--wash-below, 8%))");
    const emeraldSelector = '.state-light[data-state-tone="emerald"][data-state-side="bottom"]';
    everyRuleSets(emeraldSelector, "bottom", "calc(0px - var(--wash-below, 0px))");
    everyRuleSets(emeraldSelector, "height", "calc(58% + var(--wash-below, 0px))");
    // And no rule of any other shape, such as one more specific for a single
    // tone, may set a bottom-side position or height with a different fallback.
    const sheet = STYLESHEET.replace(/\/\*[\s\S]*?\*\//g, "");
    const bottomRules = [...sheet.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter((rule) => {
      // The browser matches `[a=b]`, `[a="b"]` and `[a = b]` alike, so compare
      // with quotes and spaces removed.
      const selector = unquoted(rule[1].trim());
      return selector.includes(".state-light") && selector.includes("[data-state-side=bottom]");
    });
    // Only the selectors this test knows may style the bottom side: a new one
    // (a :not() form, a nested one, a per-tone override) must be added here on
    // purpose, with its replay fallback checked, not slip in unseen.
    const known = new Set([unquoted(bottomSelector), unquoted(emeraldSelector)]);
    const unknown = bottomRules.map((rule) => unquoted(rule[1].trim())).filter((selector) => !known.has(selector));
    expect(unknown).toEqual([]);
    for (const rule of bottomRules) {
      const fallback = unquoted(rule[1]).includes("data-state-tone=emerald") ? "0px" : "8%";
      for (const match of rule[2].matchAll(/(?:^|;)\s*(bottom|height)\s*:\s*([^;]+)/g)) {
        expect(match[2].replace(/\s+/g, " ").trim(), `${rule[1].trim()} ${match[1]}`).toContain(`var(--wash-below, ${fallback})`);
      }
    }
  });
});
