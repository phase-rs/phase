// @vitest-environment node
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";

import { loadConfigFromFile, resolveConfig, type Plugin, type PluginOption } from "vite";
import type { VitePluginPWAAPI } from "vite-plugin-pwa";
import { describe, expect, it, vi } from "vitest";

const CLIENT = path.resolve(__dirname, "../../..");

/** The production build's plugins, flattened out of any nested presets. */
async function buildConfig() {
  const loaded = await loadConfigFromFile(
    { command: "build", mode: "production" },
    path.join(CLIENT, "vite.config.ts"),
    CLIENT,
    "silent",
  );
  if (!loaded) throw new Error("vite.config.ts did not load");
  const options = (loaded.config.plugins ?? []) as PluginOption[];
  const plugins = (await Promise.all(options.flat(Infinity as 1))).flat(Infinity as 1) as unknown[];
  const named = plugins.filter(
    (plugin): plugin is Plugin => typeof plugin === "object" && plugin !== null && "name" in plugin,
  );
  return { define: loaded.config.define ?? {}, plugins: named };
}

function emittedAssets(plugin: Plugin): Array<{ type: string; fileName: string; source: string }> {
  const emitFile = vi.fn();
  const hook = plugin.generateBundle as unknown as (this: unknown) => void;
  hook.call({ emitFile });
  return emitFile.mock.calls.map(([file]) => file as { type: string; fileName: string; source: string });
}

describe("build manifest", () => {
  it("emits /build.json carrying the bundle's __BUILD_HASH__", async () => {
    const { define, plugins } = await buildConfig();
    // Positive control for the traversal: the sibling marker plugin is found
    // by the same lookup.
    expect(plugins.find((plugin) => plugin.name === "offline-shell-marker")).toBeDefined();

    const manifest = plugins.find((plugin) => plugin.name === "build-manifest");
    expect(manifest).toBeDefined();
    expect(manifest!.apply).toBe("build");

    const assets = emittedAssets(manifest!);
    expect(assets).toHaveLength(1);
    expect(assets[0].type).toBe("asset");
    expect(assets[0].fileName).toBe("build.json");
    expect(JSON.parse(assets[0].source)).toEqual({
      build: JSON.parse(define.__BUILD_HASH__ as string),
    });
  });

  it("enables __IS_PREVIEW_BUILD__ when ENGINE_FINGERPRINT or PREVIEW_BUILD is set", async () => {
    const prevFingerprint = process.env.ENGINE_FINGERPRINT;
    const prevPreview = process.env.PREVIEW_BUILD;
    try {
      delete process.env.ENGINE_FINGERPRINT;
      delete process.env.PREVIEW_BUILD;
      expect((await buildConfig()).define.__IS_PREVIEW_BUILD__).toBe("false");

      process.env.ENGINE_FINGERPRINT = "0123456789abcdef";
      expect((await buildConfig()).define.__IS_PREVIEW_BUILD__).toBe("true");

      delete process.env.ENGINE_FINGERPRINT;
      process.env.PREVIEW_BUILD = "true";
      expect((await buildConfig()).define.__IS_PREVIEW_BUILD__).toBe("true");
    } finally {
      if (prevFingerprint === undefined) delete process.env.ENGINE_FINGERPRINT;
      else process.env.ENGINE_FINGERPRINT = prevFingerprint;
      if (prevPreview === undefined) delete process.env.PREVIEW_BUILD;
      else process.env.PREVIEW_BUILD = prevPreview;
    }
  });
});

it.each([
  "https://data.example.test/releases/fall-2026",
  "https://DATA.Example.test:443/releases/fall-2026",
])("emits an offline runtime route for the singleton printing catalog at %s", async (dataBase) => {
  const outDir = await mkdtemp(path.join(tmpdir(), "phase-worker-test-"));
  vi.stubEnv("DATA_BASE_URL", dataBase);
  try {
    const config = await resolveConfig({
      root: CLIENT, logLevel: "silent", publicDir: false, build: { outDir },
    }, "build", "production");
    const singleton = JSON.parse(config.define?.__SCRYFALL_PRINTINGS_SINGLETONS_URL__ as string) as string;
    expect(singleton).toBe(`${dataBase}/scryfall-printings-singletons.json`);
    const pwa = config.plugins.find((plugin) => plugin.name === "vite-plugin-pwa");
    const api = pwa?.api as VitePluginPWAAPI;
    await api.generateSW();
    const worker = await readFile(path.join(outDir, "sw.js"), "utf8");
    const route = worker.match(/registerRoute\(\s*\/((?:\\.|[^/\\])+?)\/\s*,\s*new \w+\.StaleWhileRevalidate\(\{\s*["']?cacheName["']?\s*:\s*["']data-json["']/)?.[1];
    expect(route).toBeDefined();
    const pattern = new RegExp(route!);
    expect(pattern.test("https://phase.rs/scryfall-printings.json")).toBe(true);
    expect(pattern.test("https://phase.rs/scryfall-printings-singletons.json")).toBe(true);
    // Workbox only accepts cross-origin RegExp matches that start at index zero.
    const requestUrl = new URL(singleton).href;
    expect(pattern.exec(requestUrl)?.index).toBe(0);
    expect(pattern.exec(requestUrl.replace("data.example.test", "dataXexample.test"))?.index).toBeGreaterThan(0);
    expect(pattern.exec(requestUrl.replace("fall-2026", "fall-2026-sibling"))?.index).toBeGreaterThan(0);
    for (const prefix of ["https://data.phase-rs.dev", "https://data.phase-rs.dev/staging"]) {
      for (const catalog of ["scryfall-printings-singletons", "scryfall-printings", "scryfall-data"]) {
        expect(pattern.exec(`${prefix}/${catalog}.json`)?.index).toBe(0);
      }
    }
  } finally {
    vi.unstubAllEnvs();
    await rm(outDir, { recursive: true, force: true });
  }
}, 30_000);

it.each([
  "https://data.example.test/releases/fall-2026",
  "https://DATA.Example.test:443/releases/fall-2026",
])("derives the printings shard defines and their own offline runtime route at %s", async (dataBase) => {
  const manifest = JSON.parse(await readFile(path.join(CLIENT, "../data-files.json"), "utf8")) as string[];
  const prefixes = manifest
    .map((filename) => /^scryfall-printings-shard-([0-9a-f]+)\.json$/.exec(filename)?.[1])
    .filter((prefix): prefix is string => prefix !== undefined);
  expect(prefixes.length).toBeGreaterThan(0);
  const width = prefixes[0].length;
  const outDir = await mkdtemp(path.join(tmpdir(), "phase-worker-test-"));
  vi.stubEnv("DATA_BASE_URL", dataBase);
  try {
    const config = await resolveConfig({
      root: CLIENT, logLevel: "silent", publicDir: false, build: { outDir },
    }, "build", "production");
    const template = JSON.parse(config.define?.__SCRYFALL_PRINTINGS_SHARD_URL_TEMPLATE__ as string) as string;
    expect(template).toBe(`${dataBase}/scryfall-printings-shard-{prefix}.json`);
    expect(JSON.parse(config.define?.__SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__ as string)).toBe(width);

    const pwa = config.plugins.find((plugin) => plugin.name === "vite-plugin-pwa");
    const api = pwa?.api as VitePluginPWAAPI;
    await api.generateSW();
    const worker = await readFile(path.join(outDir, "sw.js"), "utf8");
    const routeOf = (cacheName: string) => worker.match(new RegExp(
      String.raw`registerRoute\(\s*\/((?:\\.|[^/\\])+?)\/\s*,\s*new \w+\.StaleWhileRevalidate\(\{\s*["']?cacheName["']?\s*:\s*["']${cacheName}["']`,
    ));
    const shardMatch = routeOf("printings-shards");
    expect(shardMatch).not.toBeNull();
    const shardRoute = new RegExp(shardMatch![1]);
    // The rule's own text: from its registerRoute( to the next one. Another
    // rule already has `maxEntries: 16`, so a whole-file match would be vacuous.
    const ruleStart = shardMatch!.index!;
    const ruleEnd = worker.indexOf("registerRoute(", ruleStart + 1);
    const ruleText = worker.slice(ruleStart, ruleEnd === -1 ? undefined : ruleEnd);
    expect(ruleText).toMatch(new RegExp(String.raw`maxEntries["']?\s*:\s*${16 ** width}\b`));

    // Workbox only accepts cross-origin RegExp matches that start at index zero.
    for (const prefix of prefixes) {
      const requestUrl = new URL(`${dataBase}/scryfall-printings-shard-${prefix}.json`).href;
      expect(shardRoute.exec(requestUrl)?.index).toBe(0);
    }
    const requestUrl = new URL(`${dataBase}/scryfall-printings-shard-${prefixes[0]}.json`).href;
    expect(shardRoute.exec(requestUrl.replace("data.example.test", "dataXexample.test"))?.index).toBeGreaterThan(0);
    expect(shardRoute.exec(requestUrl.replace("fall-2026", "fall-2026-sibling"))?.index).toBeGreaterThan(0);
    expect(shardRoute.test("https://phase.rs/scryfall-printings-shard-f.json")).toBe(true);
    expect(shardRoute.test("https://phase.rs/scryfall-printings.json")).toBe(false);
    expect(shardRoute.test("https://phase.rs/scryfall-printings-singletons.json")).toBe(false);

    const dataJsonMatch = routeOf("data-json");
    expect(dataJsonMatch).not.toBeNull();
    const dataJsonRoute = new RegExp(dataJsonMatch![1]);
    expect(dataJsonRoute.test("https://phase.rs/scryfall-printings.json")).toBe(true);
    expect(dataJsonRoute.test(requestUrl)).toBe(false);
    expect(dataJsonRoute.test("https://phase.rs/scryfall-printings-shard-f.json")).toBe(false);
  } finally {
    vi.unstubAllEnvs();
    await rm(outDir, { recursive: true, force: true });
  }
}, 30_000);

const WHOLE_MAP_TEMPLATE_OVERRIDE = "https://r2.example.test/scryfall-images.v2.{lng}.json";

it.each([
  "https://data.example.test/releases/fall-2026",
  "https://DATA.Example.test:443/releases/fall-2026",
])("derives the locale art shard defines and their own offline runtime route at %s", async (dataBase) => {
  const manifest = JSON.parse(await readFile(path.join(CLIENT, "../data-files.json"), "utf8")) as string[];
  const shards = manifest.flatMap((file) => {
    const match = /^scryfall-images\.v2\.([a-z]{2})\.shard-([0-9a-f]+)\.json$/.exec(file);
    return match ? [{ file, locale: match[1], prefix: match[2] }] : [];
  });
  expect(shards.length).toBeGreaterThan(0);
  const width = shards[0].prefix.length;
  const locales = new Set(shards.map((shard) => shard.locale));
  const outDir = await mkdtemp(path.join(tmpdir(), "phase-worker-test-"));
  vi.stubEnv("DATA_BASE_URL", dataBase);
  vi.stubEnv("SCRYFALL_IMAGES_LOCALE_URL_TEMPLATE", WHOLE_MAP_TEMPLATE_OVERRIDE);
  try {
    const config = await resolveConfig({
      root: CLIENT, logLevel: "silent", publicDir: false, build: { outDir },
    }, "build", "production");
    const template = JSON.parse(config.define?.__SCRYFALL_IMAGES_LOCALE_SHARD_URL_TEMPLATE__ as string) as string;
    expect(template).toBe(`${dataBase}/scryfall-images.v2.{lng}.shard-{prefix}.json`);
    expect(JSON.parse(config.define?.__SCRYFALL_IMAGES_LOCALE_SHARD_PREFIX_WIDTH__ as string)).toBe(width);
    expect(JSON.parse(config.define?.__SCRYFALL_IMAGES_LOCALE_SHARD_LOCALES__ as string)).toEqual([...locales].sort());
    // The test build's own declaration (vitest.config.ts) lists the same locales.
    expect(__SCRYFALL_IMAGES_LOCALE_SHARD_LOCALES__).toEqual([...locales].sort());
    // Reach guard: the env override reached this config (the whole-map template
    // honors it), and the shard template above ignored it.
    expect(JSON.parse(config.define?.__SCRYFALL_IMAGES_LOCALE_URL_TEMPLATE__ as string)).toBe(WHOLE_MAP_TEMPLATE_OVERRIDE);

    const pwa = config.plugins.find((plugin) => plugin.name === "vite-plugin-pwa");
    const api = pwa?.api as VitePluginPWAAPI;
    await api.generateSW();
    const worker = await readFile(path.join(outDir, "sw.js"), "utf8");
    const routeOf = (cacheName: string) => worker.match(new RegExp(
      String.raw`registerRoute\(\s*\/((?:\\.|[^/\\])+?)\/\s*,\s*new \w+\.StaleWhileRevalidate\(\{\s*["']?cacheName["']?\s*:\s*["']${cacheName}["']`,
    ));
    const shardMatch = routeOf("card-art-locale-shards");
    expect(shardMatch).not.toBeNull();
    const shardRoute = new RegExp(shardMatch![1]);
    // The rule's own text: from its registerRoute( to the next one.
    const ruleStart = shardMatch!.index!;
    const ruleEnd = worker.indexOf("registerRoute(", ruleStart + 1);
    const ruleText = worker.slice(ruleStart, ruleEnd === -1 ? undefined : ruleEnd);
    expect(ruleText).toMatch(new RegExp(String.raw`maxEntries["']?\s*:\s*${16 ** width * locales.size}\b`));

    // Workbox only accepts cross-origin RegExp matches that start at index zero.
    for (const shard of shards) {
      expect(shardRoute.exec(new URL(`${dataBase}/${shard.file}`).href)?.index).toBe(0);
    }
    const requestUrl = new URL(`${dataBase}/${shards[0].file}`).href;
    expect(shardRoute.exec(requestUrl.replace("data.example.test", "dataXexample.test"))?.index).toBeGreaterThan(0);
    expect(shardRoute.exec(requestUrl.replace("fall-2026", "fall-2026-sibling"))?.index).toBeGreaterThan(0);
    expect(shardRoute.test(new URL(`${dataBase}/scryfall-images.v2.de.json`).href)).toBe(false);
    expect(shardRoute.test(new URL(`${dataBase}/scryfall-printings-shard-0.json`).href)).toBe(false);
    expect(shardRoute.test(new URL(`${dataBase}/scryfall-images.v2.${shards[0].locale}.shard-${shards[0].prefix}0.json`).href))
      .toBe(false);

    // No other rule claims a locale shard; the whole-map and printings rules
    // still match their own files.
    const printingsMatch = routeOf("printings-shards");
    const dataJsonMatch = routeOf("data-json");
    const wholeMapMatch = routeOf("card-art-locale-maps");
    expect(printingsMatch).not.toBeNull();
    expect(dataJsonMatch).not.toBeNull();
    expect(wholeMapMatch).not.toBeNull();
    const printingsRoute = new RegExp(printingsMatch![1]);
    const wholeMapRoute = new RegExp(wholeMapMatch![1]);
    for (const route of [printingsRoute, new RegExp(dataJsonMatch![1]), wholeMapRoute]) {
      expect(route.test(requestUrl)).toBe(false);
    }
    expect(wholeMapRoute.exec("https://data.phase-rs.dev/scryfall-images.v2.de.json")?.index).toBe(0);
    expect(printingsRoute.exec(new URL(`${dataBase}/scryfall-printings-shard-0.json`).href)?.index).toBe(0);
  } finally {
    vi.unstubAllEnvs();
    await rm(outDir, { recursive: true, force: true });
  }
}, 30_000);

it("reads the locale art shards from the site root when no data base is set", async () => {
  const outDir = await mkdtemp(path.join(tmpdir(), "phase-worker-test-"));
  vi.stubEnv("DATA_BASE_URL", "");
  vi.stubEnv("SCRYFALL_IMAGES_LOCALE_URL_TEMPLATE", WHOLE_MAP_TEMPLATE_OVERRIDE);
  try {
    const config = await resolveConfig({
      root: CLIENT, logLevel: "silent", publicDir: false, build: { outDir },
    }, "build", "production");
    const template = JSON.parse(config.define?.__SCRYFALL_IMAGES_LOCALE_SHARD_URL_TEMPLATE__ as string) as string;
    expect(template).toBe("/scryfall-images.v2.{lng}.shard-{prefix}.json");
    // Reach guard: the env override reached this config.
    expect(JSON.parse(config.define?.__SCRYFALL_IMAGES_LOCALE_URL_TEMPLATE__ as string)).toBe(WHOLE_MAP_TEMPLATE_OVERRIDE);

    const pwa = config.plugins.find((plugin) => plugin.name === "vite-plugin-pwa");
    const api = pwa?.api as VitePluginPWAAPI;
    await api.generateSW();
    const worker = await readFile(path.join(outDir, "sw.js"), "utf8");
    const shardMatch = worker.match(new RegExp(
      String.raw`registerRoute\(\s*\/((?:\\.|[^/\\])+?)\/\s*,\s*new \w+\.StaleWhileRevalidate\(\{\s*["']?cacheName["']?\s*:\s*["']card-art-locale-shards["']`,
    ));
    expect(shardMatch).not.toBeNull();
    expect(shardMatch![1]).not.toContain("^https");
    expect(new RegExp(shardMatch![1]).test("https://phase.rs/scryfall-images.v2.de.shard-0.json")).toBe(true);
  } finally {
    vi.unstubAllEnvs();
    await rm(outDir, { recursive: true, force: true });
  }
}, 30_000);
