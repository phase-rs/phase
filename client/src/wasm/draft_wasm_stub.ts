/**
 * Runtime stand-in for wasm-bindgen's `draft_wasm.js` glue when Vitest runs
 * without built WASM artifacts. Keeps the default-init module contract that
 * tests importing `@wasm/draft` without a mock expect.
 */
export default function init(): void {}
