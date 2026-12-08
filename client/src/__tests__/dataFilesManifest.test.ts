import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

function defineToken(filename: string): string {
  return `__${filename.replace(/\.json$/, "").replace(/[.-]/g, "_").toUpperCase()}_URL__`;
}

describe("runtime data-file manifest", () => {
  it("has exactly one ambient Vite URL declaration per manifest entry", () => {
    const root = resolve(process.cwd(), "..");
    const manifest = JSON.parse(
      readFileSync(resolve(root, "data-files.json"), "utf8"),
    ) as string[];
    const declarations = readFileSync(resolve(root, "client/src/vite-env.d.ts"), "utf8");
    const block = declarations.match(
      /\/\/ Manifest-driven data file URLs\.[\s\S]*?\/\/ End manifest-driven data file URLs\./,
    )?.[0];
    if (!block) throw new Error("manifest-driven Vite declaration block is missing");
    const declaredTokens = [...block.matchAll(/declare const (__[A-Z0-9_]+_URL__): string;/g)]
      .map((match) => match[1]);
    const manifestTokens = manifest.map(defineToken);

    expect(manifest).toContain("combo-table.json");
    expect(declaredTokens.sort()).toEqual(manifestTokens.sort());
  });

  it("declares one complete printings shard family, matched by the test defines", () => {
    const manifest = JSON.parse(
      readFileSync(resolve(process.cwd(), "..", "data-files.json"), "utf8"),
    ) as string[];
    const prefixes = manifest
      .map((filename) => /^scryfall-printings-shard-([0-9a-f]+)\.json$/.exec(filename)?.[1])
      .filter((prefix): prefix is string => prefix !== undefined)
      .sort();
    const width = prefixes[0]?.length ?? 0;

    expect(width).toBeGreaterThanOrEqual(1);
    expect(prefixes).toEqual(
      Array.from({ length: 16 ** width }, (_, i) => i.toString(16).padStart(width, "0")),
    );
    expect(__SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__).toBe(width);
    expect(__SCRYFALL_PRINTINGS_SHARD_URL_TEMPLATE__).toBe("/scryfall-printings-shard-{prefix}.json");
  });

  it("declares one complete locale image shard family per card-content locale, beside the whole maps", () => {
    const manifest = JSON.parse(
      readFileSync(resolve(process.cwd(), "..", "data-files.json"), "utf8"),
    ) as string[];
    const capture = (pattern: RegExp) => manifest
      .map((filename) => pattern.exec(filename))
      .filter((match): match is RegExpExecArray => match !== null);
    const contentLocales = capture(/^card-data\.([a-z]{2})\.json$/).map((m) => m[1]).sort();
    const family = new Map<string, string[]>();
    for (const [, locale, prefix] of capture(/^scryfall-images\.v2\.([a-z]{2})\.shard-([0-9a-f]+)\.json$/)) {
      family.set(locale, [...(family.get(locale) ?? []), prefix]);
    }
    const width = family.get(contentLocales[0])?.[0]?.length ?? 0;

    expect(contentLocales.length).toBeGreaterThan(0);
    expect(width).toBeGreaterThanOrEqual(1);
    expect([...family.keys()].sort()).toEqual(contentLocales);
    for (const locale of contentLocales) {
      expect(family.get(locale)!.sort()).toEqual(
        Array.from({ length: 16 ** width }, (_, i) => i.toString(16).padStart(width, "0")),
      );
    }
    // The client still reads the whole per-locale maps; the shards are published beside them.
    expect(capture(/^scryfall-images\.v2\.([a-z]{2})\.json$/).map((m) => m[1]).sort()).toEqual(contentLocales);
  });
});
