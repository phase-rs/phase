// @vitest-environment node
import { spawnSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";

import { describe, expect, it } from "vitest";

const CLIENT_ROOT = path.resolve(__dirname, "../../..");
const VITEST_BIN = path.join(CLIENT_ROOT, "node_modules/vitest/vitest.mjs");

const STUB = "export default function init(): void {}\n";

function writeProjectFile(root: string, relativePath: string, contents: string): void {
  const target = path.join(root, relativePath);
  mkdirSync(path.dirname(target), { recursive: true });
  writeFileSync(target, contents);
}

function runVitest(root: string) {
  return spawnSync(
    process.execPath,
    [VITEST_BIN, "run", "--config", "vitest.config.ts", "--coverage.enabled=false"],
    { cwd: root, encoding: "utf8", env: { ...process.env, CI: "1" } },
  );
}

describe("Vitest WASM artifact cache", () => {
  it("does not reuse a cached stub resolution after the artifact appears", {}, () => {
    const root = mkdtempSync(path.join(CLIENT_ROOT, ".vitest-wasm-cache-test-"));
    try {
      writeProjectFile(root, "src/wasm/engine_wasm_stub.ts", STUB);
      writeProjectFile(root, "src/wasm/draft_wasm_stub.ts", STUB);
      writeProjectFile(
        root,
        "vitest.config.ts",
        `import { existsSync } from "node:fs";
import path from "node:path";
import { defineConfig } from "vitest/config";
import { resolveWasmTestAliases } from "../src/config/vitestWasmAliases";

export default defineConfig({
  resolve: { alias: resolveWasmTestAliases(process.cwd(), existsSync) },
  test: {
    environment: "node",
    include: ["feature.test.ts"],
    fsModuleCachePath: path.join(process.cwd(), ".vitest-cache"),
    coverage: { enabled: false },
  },
});
`,
      );
      writeProjectFile(
        root,
        "feature.test.ts",
        `import { writeFileSync } from "node:fs";
import { expect, it } from "vitest";

it("loads the real artifact export when present", async () => {
  const mod = (await import("@wasm/engine")) as Record<string, unknown>;
  writeFileSync(
    "observed.json",
    JSON.stringify({ sentinel: mod.REAL_ARTIFACT_SENTINEL ?? null }),
  );
  expect(mod.REAL_ARTIFACT_SENTINEL).toBe(true);
});
`,
      );
      const observedPath = path.join(root, "observed.json");
      const observed = () => JSON.parse(readFileSync(observedPath, "utf8")) as {
        sentinel: unknown;
      };

      const stubRun = runVitest(root);
      expect(stubRun.status).toBe(1);
      expect(observed()).toEqual({ sentinel: null });

      writeProjectFile(
        root,
        "src/wasm/engine_wasm.js",
        "export const REAL_ARTIFACT_SENTINEL = true;\nexport default function init() {}\n",
      );
      const artifactRun = runVitest(root);
      expect(artifactRun.status).toBe(0);
      expect(observed()).toEqual({ sentinel: true });

      rmSync(path.join(root, "src/wasm/engine_wasm.js"));
      const stubAgainRun = runVitest(root);
      expect(stubAgainRun.status).toBe(1);
      expect(observed()).toEqual({ sentinel: null });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
