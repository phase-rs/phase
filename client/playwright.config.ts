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
  // Retries on CI turn a timing flake into a reported "flaky" test rather than a
  // red run. Two, because a red run ejects its pull request from the merge queue,
  // and with one retry 5-9% of full runs failed on a test that was not broken.
  // The failed attempts' traces are kept in test-results, but CI uploads that
  // folder only when the shard still fails.
  retries: process.env.CI ? 2 : 0,
  workers: 1,
  // The wasm-e2e engines (size-optimized, but no LTO or wasm-opt) are large; a slow
  // runner needs room to fetch and compile them before the first draft view.
  timeout: 120_000,
  expect: { timeout: 15_000 },
  reporter: process.env.CI ? [["list"], ["github"], ["./e2e/flakySummaryReporter.ts"]] : "list",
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
    // The native draft spec needs a phase-server: it runs only under
    // playwright.native.config.ts, never under this configuration.
    { name: "chromium", use: { ...devices["Desktop Chrome"] }, testIgnore: /nativeDraft\.spec\.ts$/ },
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
