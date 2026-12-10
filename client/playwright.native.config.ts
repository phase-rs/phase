import { fileURLToPath } from "node:url";

import { defineConfig, devices } from "@playwright/test";

import base from "./playwright.config";

/**
 * The native draft spec, against a real phase-server. Run it with
 * `pnpm test:e2e --config playwright.native.config.ts`, after `pnpm build`.
 *
 * Prerequisite: a Rust toolchain (`cargo`). The `native-server` setup project
 * builds the debug phase-server with
 * `cargo build -p phase-server --bin phase-server --target-dir <repo>/target`
 * before the spec starts it from `PHASE_SERVER_BINARY`. The default
 * configuration, the one `pnpm test:e2e` runs, never selects this spec.
 */

/** The target directory the setup builds into: a flag, so the output path is fixed. */
export const PHASE_SERVER_TARGET_DIR = fileURLToPath(new URL("../target", import.meta.url));
/** The debug phase-server the setup builds and the native draft spec starts. */
export const PHASE_SERVER_BINARY = fileURLToPath(new URL("../target/debug/phase-server", import.meta.url));

export default defineConfig({
  ...base,
  projects: [
    {
      name: "native-server",
      testMatch: /nativeServer\.setup\.ts$/,
      // A cold debug build of the server and its dependencies.
      timeout: 30 * 60_000,
    },
    {
      // Against the debug phase-server the setup builds; the spec starts it itself.
      name: "native-draft",
      use: { ...devices["Desktop Chrome"], actionTimeout: 15_000 },
      testMatch: /nativeDraft\.spec\.ts$/,
      dependencies: ["native-server"],
      timeout: 180_000,
    },
  ],
});
