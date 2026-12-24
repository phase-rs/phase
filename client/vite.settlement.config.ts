import path from "node:path";
import { defineConfig, mergeConfig } from "vite";

import appConfig from "./vite.config";

// Playwright builds this entry separately. Ordinary deployment builds never
// include the driver, and existing specs still use the ordinary client dist.
export default defineConfig(async (env) => mergeConfig(await appConfig(env), {
  publicDir: false,
  build: {
    outDir: "dist-settlement",
    emptyOutDir: true,
    rollupOptions: {
      input: path.resolve(__dirname, "p2p-settlement-proof.html"),
    },
  },
}));
