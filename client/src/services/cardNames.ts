let cachedNames: string[] | null = null;
let inFlight: Promise<string[]> | null = null;

/**
 * Downloads card-names.json. Resolves to `[]` on any failure (non-ok response,
 * network error, malformed JSON) so callers never see a rejection; a failure is
 * not cached, so the next call retries.
 */
async function fetchCardNames(): Promise<string[]> {
  try {
    // Resolve via the build-time define (R2 prefix on deploy, "/card-names.json"
    // in local dev) — matching every other data-file consumer. A hardcoded
    // site-root path 404s on R2-backed deploys where data files aren't bundled.
    const resp = await fetch(__CARD_NAMES_URL__);
    if (!resp.ok) return [];
    cachedNames = (await resp.json()) as string[];
    return cachedNames;
  } catch {
    return [];
  }
}

/** Lazily load and cache all card names from card-names.json. Concurrent
 *  callers share one download. */
export function getCardNames(): Promise<string[]> {
  if (cachedNames) return Promise.resolve(cachedNames);
  inFlight ??= fetchCardNames().finally(() => {
    inFlight = null;
  });
  return inFlight;
}
