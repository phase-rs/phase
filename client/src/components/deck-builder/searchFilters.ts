import type { CardSearchFilters } from "./CardSearch";

/**
 * True when the user has entered real search criteria. Deliberately excludes
 * `browseFormat` (a legality lens, not a query). This is the single authority
 * for "is a search active" — the search trigger, the debounce, and the deck
 * builder's deck-vs-results canvas swap all key off it, so they can't desync.
 *
 * Lives in its own module (not CardSearch.tsx) so consumers can import it
 * without pulling in the CardSearch component — and so test mocks of CardSearch
 * don't shadow it.
 */
/**
 * F2: whether a tile rendered under `renderedScope` may no longer add because
 * the grid has moved to `currentScope` (e.g. the tile is still animating out
 * after a scope switch cleared the result array). Tiles without a scope are
 * deck-view rows, never stale.
 */
export function isStaleResultScope(renderedScope: string | undefined, currentScope: string): boolean {
  return renderedScope !== undefined && renderedScope !== currentScope;
}

/**
 * Whether the compatibility answer behind a scope is usable. A ready scope
 * was produced under a resolved answer; pending/failed scopes are not
 * actionable. Part of the scope key itself: a ready search with no commander
 * and a pending search with a stale Piper answer can otherwise share the
 * same browse/deck/identity segments, and the key alone could not tell the
 * ready tile from the stale one.
 */
export type SearchScopeReadiness = "ready" | "pending" | "failed";

export interface SearchScopeParts {
  browseFormat: string;
  deckFormat: string | undefined;
  colorIdentity: readonly string[] | undefined;
  wildcards: number | undefined;
  readiness: SearchScopeReadiness;
}

/**
 * Single authority for the search scope string. Batch creation (CardSearch's
 * result stamp), invalidation (its scope-change key), and the add guard
 * (DeckBuilder's live key) all build their keys here, so the three sites
 * cannot desync.
 */
export function buildSearchScopeKey(parts: SearchScopeParts): string {
  return `${parts.browseFormat}|${parts.deckFormat ?? ""}|${parts.colorIdentity?.join(",") ?? ""}|${parts.wildcards ?? ""}|${parts.readiness}`;
}

export interface SearchScopeInputs<I extends readonly string[]> {
  browseFormat: string;
  deckFormat: string | undefined;
  colorIdentity: I | undefined;
  wildcards: number | undefined;
  pending: boolean;
  failed: boolean;
}

export interface NormalizedSearchScope<I extends readonly string[]> {
  /** Browse format follows the deck format (Legal mode). */
  inLegalMode: boolean;
  readiness: SearchScopeReadiness;
  /** Identity and wildcards actually constraining the scope (Legal mode only). */
  identity: I | undefined;
  wildcards: number | undefined;
  scopeKey: string;
}

/**
 * Single normalization for Legal search scope. The engine query inputs, the
 * batch stamp, the invalidation key, and the add-guard live key all derive
 * from one call, so the sites cannot supply different inputs: the Legal-mode
 * gate, the pending/failed-to-readiness mapping, and the identity/wildcard
 * gating live here, not at each call site.
 */
export function normalizeSearchScope<I extends readonly string[]>(
  inputs: SearchScopeInputs<I>,
): NormalizedSearchScope<I> {
  const inLegalMode =
    inputs.deckFormat !== undefined && inputs.browseFormat === inputs.deckFormat;
  const readiness: SearchScopeReadiness = !inLegalMode
    ? "ready"
    : inputs.failed
      ? "failed"
      : inputs.pending
        ? "pending"
        : "ready";
  const identity = inLegalMode ? inputs.colorIdentity : undefined;
  const wildcards = inLegalMode ? inputs.wildcards : undefined;
  return {
    inLegalMode,
    readiness,
    identity,
    wildcards,
    scopeKey: buildSearchScopeKey({
      browseFormat: inputs.browseFormat,
      deckFormat: inputs.deckFormat,
      colorIdentity: identity,
      wildcards,
      readiness,
    }),
  };
}

export function hasSearchCriteria(filters: CardSearchFilters): boolean {
  return Boolean(
    // `text` is the raw, untrimmed input box value, so a whitespace-only query
    // ("   ") is not real criteria — trim before testing, or it would trip the
    // search trigger + deck-vs-results canvas swap for an effectively empty query.
    filters.text.trim()
      || filters.colors.length > 0
      || filters.type
      || filters.cmcMax !== undefined
      || filters.sets.length > 0,
  );
}
