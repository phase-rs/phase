import { defineConfig, devices } from "@playwright/test";

/**
 * `vite preview` serving the built client (`pnpm build` first): a production
 * build that bundles the WASM engines in `src/wasm/`. The port is
 * fixed and strict, so a stale server on it fails the run instead of being
 * tested in its place.
 */
const PREVIEW_URL = "http://127.0.0.1:4173";
const SETTLEMENT_URL = "http://127.0.0.1:4174";

export default defineConfig({
  testDir: "./e2e",
  outputDir: "./test-results",
  forbidOnly: Boolean(process.env.CI),
  retries: 0,
  workers: 1,
  // The wasm-dev engines (opt-level 2, but no LTO or wasm-opt) are large; a slow
  // runner needs room to fetch and compile them before the first draft view.
  timeout: 120_000,
  expect: { timeout: 15_000 },
  reporter: process.env.CI ? [["list"], ["github"]] : "list",
  use: {
    baseURL: PREVIEW_URL,
    locale: "en-US",
    // The built client registers a Workbox service worker that caches the
    // data files, and `page.route` does not see requests a service worker
    // answers. Blocking it keeps every data file the spec serves in view.
    serviceWorkers: "block",
    trace: "retain-on-failure",
  },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] }, testIgnore: /nativeDraft\.spec\.ts$/ },
    {
      // Runs last, against a debug phase-server the spec starts itself.
      name: "native-draft",
      use: { ...devices["Desktop Chrome"], actionTimeout: 15_000 },
      testMatch: /nativeDraft\.spec\.ts$/,
      dependencies: ["chromium"],
      timeout: 180_000,
    },
  ],
  webServer: [
    {
      command: "pnpm exec vite preview --host 127.0.0.1 --port 4173 --strictPort",
      url: PREVIEW_URL,
      reuseExistingServer: false,
    },
    {
      // No CI flags or workflow changes: build only the proof into a separate
      // output, with the production app's worker/alias/define configuration.
      command: "pnpm exec vite build --config vite.settlement.config.ts && pnpm exec vite preview --config vite.settlement.config.ts --host 127.0.0.1 --port 4174 --strictPort",
      url: `${SETTLEMENT_URL}/p2p-settlement-proof.html`,
      reuseExistingServer: false,
      timeout: 120_000,
    },
  ],
});
