/**
 * Where the build puts files the app can do without (the interface styles).
 * `vite.config.ts` writes them there and keeps them out of the precache, and
 * `chunkReloadHandler` knows them by it when one fails to load.
 */
export const OPTIONAL_ASSETS_DIR = "assets/ui-style";
