import type { DerivedViews, KeywordView, ObjectId } from "../../adapter/types.ts";

/** Build a wire projection from rows written per card, sharing lists across both maps. */
export function buildKeywordViews(
  markers: Record<ObjectId, KeywordView[]>,
  previewOnly?: Record<ObjectId, KeywordView[]>,
): Pick<DerivedViews, "keyword_lists" | "keyword_markers" | "preview_only_keywords"> {
  const lists: KeywordView[][] = [];
  const indices = new Map<string, number>();
  const indexByCard = (rowsByCard: Record<ObjectId, KeywordView[]>): Record<ObjectId, number> =>
    Object.fromEntries(Object.entries(rowsByCard).map(([id, rows]) => {
      const key = JSON.stringify(rows);
      let index = indices.get(key);
      if (index === undefined) {
        index = lists.length;
        lists.push(rows);
        indices.set(key, index);
      }
      return [id, index];
    }));

  return {
    keyword_lists: lists,
    keyword_markers: indexByCard(markers),
    ...(previewOnly && { preview_only_keywords: indexByCard(previewOnly) }),
  };
}
