import type { DerivedViews, KeywordView, ObjectId } from "../adapter/types.ts";

export function getKeywordRows(
  derived: DerivedViews | undefined,
  objectId: ObjectId | undefined,
  field: "keyword_markers" | "preview_only_keywords" = "keyword_markers",
): readonly KeywordView[] | undefined {
  if (objectId === undefined) return undefined;
  const index = derived?.[field]?.[objectId];
  return index === undefined ? undefined : derived?.keyword_lists?.[index];
}
