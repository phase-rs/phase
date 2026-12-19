import {
  DraftAdapter,
  type DraftCardInstance,
  type DraftPoolGroup,
  type DraftPoolGroupKind,
  type PoolFilter,
  type PoolFilterOptions,
  type PoolListingProjection,
  type PoolListingRequest,
} from "../adapter/draft-adapter";

// ── Limited build screen pool filters (#7507) ───────────────────────────
//
// The ENGINE is the single ordering and filtering authority (#7546 review):
// `draft_core::view::project_pool_listing` decides which instances match, in
// which order and how many, and this module only carries the display's
// PRESENTATION state — the typed `PoolFilter` the user has assembled, chip
// toggling, and the delegation call. Nothing here reads `DraftCardInstance`
// game data.

export const EMPTY_POOL_FILTER: PoolFilter = {
  query: "",
  types: [],
  colors: [],
  rarities: [],
};

/** Mirror of `PoolFilter::is_active`: is there anything to ask the engine? */
export function poolFilterActive(filter: PoolFilter): boolean {
  return (
    filter.query.trim() !== "" ||
    filter.types.length > 0 ||
    filter.colors.length > 0 ||
    filter.rarities.length > 0 ||
    filter.mana_value != null
  );
}

/** Toggle one kind within an axis selection. */
export function toggleKind(
  selected: DraftPoolGroupKind[],
  kind: DraftPoolGroupKind,
): DraftPoolGroupKind[] {
  return selected.includes(kind)
    ? selected.filter((k) => k !== kind)
    : [...selected, kind];
}

/**
 * The chips one axis offers: exactly the groups the engine delivered for this
 * pool, in engine order — no hand-kept kind list, no empty chips.
 */
export function axisKinds(groups: DraftPoolGroup[]): DraftPoolGroupKind[] {
  return groups.map((group) => group.kind);
}

/**
 * Ask the engine for its final projection of `listing` for one display
 * request: the copies the filter keeps by primary group, each group in its
 * final order, and the listing's matching and total counts. The display
 * renders exactly this result. Classification happens inside draft-core, so no
 * wire-delivered groups are involved.
 */
export function projectPoolListing(
  listing: readonly DraftCardInstance[],
  request: PoolListingRequest,
): Promise<PoolListingProjection> {
  return new DraftAdapter().projectPoolListing(listing, request);
}

/**
 * The engine-owned filter option lists for a pool whose delivered view
 * predates the option fields (legacy). Computed by draft-core from the
 * instances alone — never reconstructed here.
 */
export function fetchPoolFilterOptions(
  pool: readonly DraftCardInstance[],
): Promise<PoolFilterOptions> {
  return new DraftAdapter().poolFilterOptions(pool);
}
