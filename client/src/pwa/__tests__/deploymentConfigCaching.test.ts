// @vitest-environment node
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import type { ConfigEnv, UserConfigFnObject } from "vite";
import type { VitePWAOptions } from "vite-plugin-pwa";
import { describe, expect, it, vi } from "vitest";

// The production build hands these Workbox options to vite-plugin-pwa, which
// writes them into the generated service worker. Capture them at that
// boundary so the rule under test is the one that ships.
const captured = vi.hoisted(() => ({ options: undefined as Partial<VitePWAOptions> | undefined }));

vi.mock("vite-plugin-pwa", () => ({
  VitePWA: (options: Partial<VitePWAOptions>) => {
    captured.options = options;
    return [];
  },
}));

import viteConfig from "../../../vite.config";

type RuntimeCaching = NonNullable<NonNullable<VitePWAOptions["workbox"]>["runtimeCaching"]>[number];
type MatchCallback = (options: { sameOrigin: boolean; url: URL; request: { destination: string } }) => boolean;

const productionConfig = () => (viteConfig as UserConfigFnObject)({ command: "build", mode: "production" } as ConfigEnv);

async function workboxOptions() {
  captured.options = undefined;
  await productionConfig();
  // Assigned by the VitePWA mock during the call above.
  const options = captured.options as Partial<VitePWAOptions> | undefined;
  const workbox = options?.workbox;
  if (!workbox) throw new Error("vite.config.ts did not configure Workbox");
  return workbox;
}

/**
 * The first runtime rule Workbox would route this script request to, from a
 * page on `origin` (Workbox tries the rules in order).
 */
function routeFor(runtimeCaching: readonly RuntimeCaching[], href: string, origin: string): RuntimeCaching | undefined {
  const url = new URL(href);
  const sameOrigin = url.origin === origin;
  const request = { destination: "script" };
  return runtimeCaching.find(({ urlPattern }) => {
    if (typeof urlPattern === "function") return (urlPattern as MatchCallback)({ sameOrigin, url, request });
    if (urlPattern instanceof RegExp) {
      // Workbox's RegExpRoute only accepts a cross-origin match at index 0.
      const match = urlPattern.exec(url.href);
      return match !== null && (sameOrigin || match.index === 0);
    }
    return urlPattern === url.href || urlPattern === url.pathname;
  });
}

const ORIGIN = "https://self-hosted.example";

describe("the deployment's /config.js under the service worker", () => {
  it("is fetched network-first so an offline start keeps the last deployed copy", async () => {
    const { globIgnores = [], runtimeCaching = [] } = await workboxOptions();

    // Never precached: a precached copy would pin the build-time placeholder.
    expect(globIgnores).toContain("**/config.js");

    const rule = routeFor(runtimeCaching, `${ORIGIN}/config.js`, ORIGIN);
    expect(rule?.handler).toBe("NetworkFirst");
    // A network timeout would serve a stale project while the network is up.
    expect(rule?.options?.networkTimeoutSeconds).toBeUndefined();
  });

  it.each([
    ["another origin's config.js", "https://elsewhere.example/config.js"],
    ["a nested config.js", `${ORIGIN}/assets/config.js`],
  ])("does not cache %s as the deployment's config", async (_label, href) => {
    const { runtimeCaching = [] } = await workboxOptions();
    const deploymentConfigRule = routeFor(runtimeCaching, `${ORIGIN}/config.js`, ORIGIN);
    expect(deploymentConfigRule).toBeDefined();
    expect(routeFor(runtimeCaching, href, ORIGIN)).not.toBe(deploymentConfigRule);
  });
});

describe("the optional interface styles under the service worker", () => {
  const uiStyleDir = path.resolve(__dirname, "../../uiStyle");
  const stylesDir = path.join(uiStyleDir, "styles");
  const families = new Set(readdirSync(stylesDir)
    .filter((file) => file.endsWith(".ts"))
    .flatMap((file) => [...readFileSync(path.join(stylesDir, file), "utf8").matchAll(/@fontsource(?:-variable)?\/([\w-]+)\//g)])
    .map((match) => match[1]));

  /** The built paths of a chunk's script and stylesheet, by the production build's own naming. */
  async function builtPaths(name: string, facadeModuleId: string | null) {
    const output = (await productionConfig()).build?.rollupOptions?.output;
    if (!output || Array.isArray(output)) throw new Error("vite.config.ts did not configure one build output");
    const { chunkFileNames, assetFileNames } = output;
    if (typeof chunkFileNames !== "function" || typeof assetFileNames !== "function") throw new Error("output names are not functions");
    return [
      chunkFileNames({ name, facadeModuleId } as Parameters<typeof chunkFileNames>[0]),
      assetFileNames({ names: [`${name}.css`] } as Parameters<typeof assetFileNames>[0]),
    ].map((file) => file.replace("[name]", name).replace("[hash]", "AbC123").replace("[extname]", ".css"));
  }

  it("keep their stylesheets and components out of the download every player gets, cached on first use", async () => {
    const { globIgnores = [], runtimeCaching = [] } = await workboxOptions();
    expect(globIgnores).toContain("**/assets/ui-style/**");
    const styles = readdirSync(stylesDir).filter((file) => file.endsWith(".ts")).map((file) => path.parse(file).name);
    expect(styles.length).toBeGreaterThan(0);
    const files = [
      ...(await Promise.all(styles.map((style) => builtPaths(style, path.join(stylesDir, `${style}.ts`))))).flat(),
      ...await builtPaths("ui-style-shared", null),
      (await builtPaths("ArcadeHomeMenu", path.join(uiStyleDir, "ArcadeHomeMenu.tsx")))[0],
      (await builtPaths("UiStyleLayer", path.join(uiStyleDir, "UiStyleLayer.tsx")))[0],
    ];
    for (const file of files) {
      expect(file).toMatch(/^assets\/ui-style\//);
      const rule = routeFor(runtimeCaching, `${ORIGIN}/${file}`, ORIGIN);
      expect(rule?.handler).toBe("CacheFirst");
      expect(rule?.options?.cacheName).toBe("ui-style");
    }
  });

  it("leave the app's own chunks where they are precached from", async () => {
    // applyUiStyle.ts is part of the app itself: the default look runs it.
    for (const source of ["App.tsx", "uiStyle/applyUiStyle.ts", "pages/GamePage.tsx"]) {
      const files = await builtPaths("index", path.resolve(__dirname, "../..", source));
      for (const file of files) expect(file).toMatch(/^assets\/index-/);
    }
  });

  it("keep their fonts out of it too", async () => {
    const { globIgnores = [], runtimeCaching = [] } = await workboxOptions();
    expect(families.size).toBeGreaterThan(0);
    for (const family of families) {
      expect(globIgnores).toContain(`**/${family}-*.woff2`);
      const rule = routeFor(runtimeCaching, `${ORIGIN}/assets/${family}-latin-400-normal-AbC123.woff2`, ORIGIN);
      expect(rule?.options?.cacheName).toBe("ui-style");
    }
  });

  it("does not take over the app's own fonts", async () => {
    const { globIgnores = [], runtimeCaching = [] } = await workboxOptions();
    expect(globIgnores.some((glob) => glob.includes("newsreader") || glob.includes("mana"))).toBe(false);
    expect(routeFor(runtimeCaching, `${ORIGIN}/assets/newsreader-latin-wght-normal-AbC123.woff2`, ORIGIN)).toBeUndefined();
  });
});
