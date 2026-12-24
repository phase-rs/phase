import type { Keyword } from "../adapter/types";

/** Stable display identity, including parameter values, independent of key order. */
export function keywordIdentity(keyword: Keyword): string {
  if (typeof keyword === "string") return keyword;
  return JSON.stringify(keyword, (_key, value: unknown) =>
    value !== null && typeof value === "object" && !Array.isArray(value)
      ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0))
      : value,
  );
}
