import { expect, it } from "vitest";

import { buildKeywordViews } from "../../test/factories/keywordViews.ts";
import { getKeywordRows } from "../keywordRows.ts";

it("resolves shared keyword lists and ignores a dangling index", () => {
  const views = buildKeywordViews({
    1: [{ keyword: "Flying", origin: { kind: "printed" } }],
    2: [{ keyword: "Flying", origin: { kind: "printed" } }],
  }, {
    1: [{ keyword: "Vigilance", origin: { kind: "printed" } }],
  });
  const derived = { ...views, keyword_markers: { ...views.keyword_markers, 3: 99 } };

  const flying = getKeywordRows(derived, 1);
  expect(flying).toEqual([{ keyword: "Flying", origin: { kind: "printed" } }]);
  expect(getKeywordRows(derived, 2)).toBe(flying);
  expect(getKeywordRows(derived, 1, "preview_only_keywords")).toEqual([
    { keyword: "Vigilance", origin: { kind: "printed" } },
  ]);
  expect(getKeywordRows(derived, 3)).toBeUndefined();
  expect(getKeywordRows(derived, 4)).toBeUndefined();
  expect(getKeywordRows({ keyword_lists: views.keyword_lists }, 1)).toBeUndefined();
  expect(getKeywordRows({ keyword_markers: derived.keyword_markers }, 1)).toBeUndefined();
});
