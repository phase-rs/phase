/**
 * The set picker's search and quick category filters. Presentation only: every
 * field read here is catalog metadata the data pipeline wrote, and narrowing
 * the grid never changes what may be drafted.
 */

export const SET_CATEGORIES = ["all", "recent", "standard", "masters", "remastered"] as const;

export type SetCategory = (typeof SET_CATEGORIES)[number];

/** How many of the newest sets the "Recent" filter shows. */
export const RECENT_SET_COUNT = 12;

export interface FilterableSet {
  code: string;
  name: string;
  /** Release date from `draft-pools.json`; absent when the set has none. */
  releasedAt?: string;
  /** `standard_legality` from `draft-pools.json`; absent in older data files. */
  standardLegality?: "legal" | "not_legal";
  /** MTGJSON set type from `set-list.json`, e.g. `"masters"`. */
  setType?: string;
}

/** Sets in `category`. `sets` must be ordered newest first. */
function inCategory<T extends FilterableSet>(sets: readonly T[], category: SetCategory): T[] {
  // MTGJSON types remasters as `masters`; only the printed name separates them.
  const isRemastered = (set: T) => set.name.includes("Remastered");
  switch (category) {
    case "all":
      return [...sets];
    case "recent":
      // A set without a date cannot be placed among the newest.
      return sets.filter((set) => set.releasedAt).slice(0, RECENT_SET_COUNT);
    case "standard":
      return sets.filter((set) => set.standardLegality === "legal");
    case "masters":
      return sets.filter((set) => set.setType === "masters" && !isRemastered(set));
    case "remastered":
      return sets.filter(isRemastered);
  }
}

/**
 * The filters worth offering: one that would show nothing (its metadata is not
 * in the loaded data) is left out.
 */
export function availableCategories(sets: readonly FilterableSet[]): SetCategory[] {
  return SET_CATEGORIES.filter(
    (category) => category === "all" || inCategory(sets, category).length > 0,
  );
}

/** Sets in `category` whose name or code contains `query`, order preserved. */
export function filterSets<T extends FilterableSet>(
  sets: readonly T[],
  category: SetCategory,
  query: string,
): T[] {
  const needle = query.trim().toLowerCase();
  return inCategory(sets, category).filter(
    (set) =>
      set.name.toLowerCase().includes(needle) || set.code.toLowerCase().includes(needle),
  );
}
