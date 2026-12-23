/**
 * Runtime caches that an earlier service worker filled and the current one no
 * longer routes to (see the `runtimeCaching` rules in vite.config.ts). Workbox's
 * `cleanupOutdatedCaches` removes only outdated precaches, so a retired runtime
 * cache stays on the device until the page deletes it.
 */
export const RETIRED_RUNTIME_CACHES = [
  // Whole per-language card-art maps (`scryfall-images.v2.<lng>.json`, about
  // 40 MB each), replaced by the per-oracle `card-art-locale-shards` cache.
  "card-art-locale-maps",
] as const satisfies readonly string[];

function cacheStorage(): CacheStorage | undefined {
  try {
    // Undefined outside a secure context and in hosts without CacheStorage.
    return globalThis.caches as CacheStorage | undefined;
  } catch {
    // Some browsers throw on access when storage is blocked.
    return undefined;
  }
}

/**
 * Deletes every retired runtime cache. Best effort: it never rejects, and is a
 * no-op where CacheStorage is unavailable, so startup must not await it.
 */
export async function deleteRetiredCaches(): Promise<void> {
  const storage = cacheStorage();
  if (storage === undefined) return;
  await Promise.all(RETIRED_RUNTIME_CACHES.map(async (name) => {
    try {
      await storage.delete(name);
    } catch {
      // Best effort: the next startup tries again.
    }
  }));
}
