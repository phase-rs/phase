let cachedNames: readonly string[] | null = null;
let inFlight: Promise<readonly string[]> | null = null;

/**
 * Downloads card-names.json. Resolves to `[]` on any failure (non-ok response,
 * network error, malformed JSON, a body that is not an array) so callers never
 * see a rejection; a failure is not cached, so the next call retries.
 */
async function fetchCardNames(): Promise<readonly string[]> {
  try {
    // Resolve via the build-time define (R2 prefix on deploy, "/card-names.json"
    // in local dev) — matching every other data-file consumer. A hardcoded
    // site-root path 404s on R2-backed deploys where data files aren't bundled.
    const resp = await fetch(__CARD_NAMES_URL__);
    if (!resp.ok) return [];
    const body: unknown = await resp.json();
    if (!Array.isArray(body)) return [];
    cachedNames = body as string[];
    return cachedNames;
  } catch {
    return [];
  }
}

/** Lazily load and cache all card names from card-names.json. Concurrent
 *  callers share one download. */
export function getCardNames(): Promise<readonly string[]> {
  if (cachedNames) return Promise.resolve(cachedNames);
  inFlight ??= fetchCardNames().finally(() => {
    inFlight = null;
  });
  return inFlight;
}
