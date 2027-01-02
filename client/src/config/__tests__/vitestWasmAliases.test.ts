import { existsSync } from "node:fs";
import path from "node:path";

import { loadConfigFromFile } from "vite";
import { describe, expect, it } from "vitest";

import { resolveWasmTestAliases } from "../vitestWasmAliases";

const CLIENT_ROOT = path.resolve(__dirname, "../../..");

describe("resolveWasmTestAliases", () => {
  it("uses the real WASM build artifacts when present", () => {
    expect(resolveWasmTestAliases(CLIENT_ROOT, () => true)).toEqual({
      "@wasm/engine": path.join(CLIENT_ROOT, "src/wasm/engine_wasm.js"),
      "@wasm/draft": path.join(CLIENT_ROOT, "src/wasm/draft_wasm.js"),
    });
  });

  it("falls back to distinct stub modules when the artifacts are absent", () => {
    expect(resolveWasmTestAliases(CLIENT_ROOT, () => false)).toEqual({
      "@wasm/engine": path.join(CLIENT_ROOT, "src/wasm/engine_wasm_stub.ts"),
      "@wasm/draft": path.join(CLIENT_ROOT, "src/wasm/draft_wasm_stub.ts"),
    });
  });

  it("changes the alias map when artifact presence changes", () => {
    // The resolved alias map is part of Vitest's fsModuleCache environment
    // hash: it must differ across states or cached transforms keep the stub.
    expect(resolveWasmTestAliases(CLIENT_ROOT, () => false)).not.toEqual(
      resolveWasmTestAliases(CLIENT_ROOT, () => true),
    );
  });

  it("feeds the aliases into both the unit and integration Vitest configs", async () => {
    const load = (file: string) =>
      loadConfigFromFile({ command: "serve", mode: "test" }, path.join(CLIENT_ROOT, file));
    const [unit, integration] = await Promise.all([
      load("vitest.config.ts"),
      load("vitest.integration.config.ts"),
    ]);
    const expected = resolveWasmTestAliases(CLIENT_ROOT, existsSync);
    expect(unit?.config.resolve?.alias).toEqual(expected);
    expect(integration?.config.resolve?.alias).toEqual(expected);
  });
});
