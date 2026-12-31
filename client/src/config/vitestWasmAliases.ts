import path from "node:path";

/**
 * Runtime WASM artifacts emitted by `scripts/build-wasm.sh`, relative to the
 * client root. Both are gitignored, so a fresh checkout and CI have neither.
 * Each has its own stub module so mocking one specifier never aliases the
 * other.
 */
const WASM_MODULES = {
  "@wasm/engine": {
    artifact: "src/wasm/engine_wasm.js",
    stub: "src/wasm/engine_wasm_stub.ts",
  },
  "@wasm/draft": {
    artifact: "src/wasm/draft_wasm.js",
    stub: "src/wasm/draft_wasm_stub.ts",
  },
} as const;

/**
 * Resolve the `@wasm/*` aliases for a Vitest run: the real build artifact when
 * it exists, otherwise the stub module.
 *
 * The aliases are part of Vite's resolved config, which Vitest includes in its
 * `fsModuleCache` environment hash. Choosing the replacement here therefore
 * invalidates transforms cached for the other artifact state. A plugin
 * `resolveId` decision would not be part of that cache key.
 */
export function resolveWasmTestAliases(
  clientRoot: string,
  artifactExists: (artifactPath: string) => boolean,
): Record<string, string> {
  return Object.fromEntries(
    Object.entries(WASM_MODULES).map(([specifier, { artifact, stub }]) => {
      const artifactPath = path.resolve(clientRoot, artifact);
      return [
        specifier,
        artifactExists(artifactPath)
          ? artifactPath
          : path.resolve(clientRoot, stub),
      ];
    }),
  );
}
