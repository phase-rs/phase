import type { DerivedViews, GameState, Keyword, KeywordView, PermanentStatusView } from "../adapter/types";
import { getKeywordDetail, getKeywordName, keywordIdentity } from "../viewmodel/keywordProps";

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

function isId(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

interface LegacyKeyword {
  keyword: Keyword;
  key: string;
}

function readKeywords(values: unknown, excluded?: ReadonlySet<string>): LegacyKeyword[] {
  const keywords: LegacyKeyword[] = [];
  if (!Array.isArray(values)) return keywords;
  for (const value of values as unknown[]) {
    if (typeof value === "string") {
      if (value && !excluded?.has(value)) keywords.push({ keyword: value, key: value });
      continue;
    }
    const entry = record(value);
    if (!entry) continue;
    const keys = Object.keys(entry);
    if (keys.length !== 1 || entry[keys[0]] == null) continue;
    // Use the consumer's open-union readers rather than re-specifying every
    // parameterized keyword payload for this old writer.
    try {
      if (!getKeywordName(entry)) continue;
      const detail = getKeywordDetail(entry);
      if (detail !== null && typeof detail !== "string") continue;
      const key = keywordIdentity(entry);
      if (!excluded?.has(key)) keywords.push({ keyword: entry, key });
    } catch {
      // A damaged keyword row must not prevent the rest of the board opening.
    }
  }
  return keywords;
}

function hasPublicFace(object: Record<string, unknown>): boolean {
  return object.face_down === false && object.component_face_down !== true;
}

/** Adapt the pre-keyword-lists writer (17373f22ac) for display, without changing retained or committed wire bytes. */
export function normalizeTerminalFinalView(view: GameState): GameState {
  const derived = record(view.derived);
  if (!derived || "keyword_lists" in derived || "keyword_markers" in derived
    || "preview_only_keywords" in derived || "battlefield_statuses" in derived) return view;

  const {
    battlefield_keyword_badges: legacyBadges,
    temporary_cant_be_blocked: legacyTemporary,
    cant_be_blocked: legacyUnblockable,
    ...unchanged
  } = derived;
  const objects = record(view.objects);
  if (!objects || !Array.isArray(view.battlefield)) return view;
  const badges = record(legacyBadges);
  const temporary = record(legacyTemporary);
  const unblockable = Array.isArray(legacyUnblockable) ? new Set(legacyUnblockable.filter(isId)) : undefined;
  const ringBearers = record(view.ring_bearer);
  const keywordLists: KeywordView[][] = [];
  const listIndexes = new Map<string, number>();
  const keywordMarkers: Record<number, number> = {};
  const previewOnlyKeywords: Record<number, number> = {};
  const statuses: Record<number, PermanentStatusView[]> = {};

  const indexList = (keywords: LegacyKeyword[]) => {
    const key = JSON.stringify(keywords.map((row) => row.key));
    const index = listIndexes.get(key);
    if (index !== undefined) return index;
    const next = keywordLists.length;
    keywordLists.push(keywords.map(({ keyword }) => ({ keyword, origin: { kind: "unknown" } })));
    listIndexes.set(key, next);
    return next;
  };

  for (const id of view.battlefield) {
    if (!isId(id)) continue;
    const object = record(objects[id]);
    if (!object || object.zone !== "Battlefield") continue;
    const markers = readKeywords(badges?.[id]);
    if (markers.length > 0) keywordMarkers[id] = indexList(markers);
    const markerKeys = markers.length > 0 ? new Set(markers.map((row) => row.key)) : undefined;
    const preview = readKeywords(object.keywords, markerKeys);
    if (preview.length > 0) previewOnlyKeywords[id] = indexList(preview);

    const rows: PermanentStatusView[] = [];
    const goadedBy = Array.isArray(object.goaded_by) ? object.goaded_by.filter(isId) : [];
    if (goadedBy.length > 0) rows.push({ kind: "goaded", players: goadedBy });
    if (object.is_suspected === true) rows.push({ kind: "suspected" });
    const publicFace = hasPublicFace(object);
    if (publicFace && record(object.case_state)?.is_solved === true) rows.push({ kind: "solved" });
    if (record(object.phase_status)?.status === "PhasedOut") rows.push({ kind: "phased_out" });
    if (isId(object.controller) && ringBearers?.[object.controller] === id) rows.push({ kind: "ring_bearer" });
    // The old list controlled badge presence. The map only supplied the tooltip.
    if (unblockable?.has(id)) {
      const sourceId = temporary?.[id];
      const source = isId(sourceId) ? record(objects[sourceId]) : undefined;
      const name = source?.zone === "Battlefield" && hasPublicFace(source)
        && record(source.phase_status)?.status !== "PhasedOut" ? source.name : undefined;
      rows.push(typeof name === "string" && name.length > 0
        ? { kind: "cant_be_blocked", source_name: name } : { kind: "cant_be_blocked" });
    }
    if (isId(object.paired_with) && object.paired_with !== id) rows.push({ kind: "paired" });
    if (publicFace && isId(object.class_level) && object.class_level > 0 && object.class_level <= 255) {
      rows.push({ kind: "class_level", level: object.class_level });
    }
    if (rows.length > 0) statuses[id] = rows;
  }

  if (keywordLists.length === 0 && Object.keys(statuses).length === 0) return view;
  const normalized: DerivedViews = {
    ...unchanged,
    ...(keywordLists.length > 0 ? { keyword_lists: keywordLists } : {}),
    ...(Object.keys(keywordMarkers).length > 0 ? { keyword_markers: keywordMarkers } : {}),
    ...(Object.keys(previewOnlyKeywords).length > 0 ? { preview_only_keywords: previewOnlyKeywords } : {}),
    ...(Object.keys(statuses).length > 0 ? { battlefield_statuses: statuses } : {}),
  };
  return { ...view, derived: normalized };
}
