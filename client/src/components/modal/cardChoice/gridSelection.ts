import type { GameObject, ObjectId } from "../../../adapter/types.ts";

type ObjLookup = Record<ObjectId, GameObject | undefined>;
/** The engine's `derived.mana_values`; an object with mana value 0 has no entry. */
export type ManaValues = Readonly<Record<string, number>>;

export type SortKey = "none" | "name" | "cmc" | "type" | "color";
export type GroupKey = "none" | "type" | "color";
// Hide-filter dimensions. `"playable"` reads the engine-provided legal-action
// Set (never re-derived here); the type buckets are principled core-type
// partitions — the fundamental land/nonland split (CR 305 lands are uncastable,
// once-per-turn) plus creatures (CR 302). Display-only, like SortKey/GroupKey.
export type FilterKey = "none" | "playable" | "creatures" | "lands" | "nonland";

function primaryType(obj: GameObject | undefined): string {
  return obj?.card_types.core_types[0] ?? "";
}

// All core card types of an object (e.g. ["Artifact", "Creature"]). Membership is
// checked across the WHOLE array — not just the primary type — so an Artifact
// Creature counts as a creature and Dryad Arbor (a Land Creature) counts as both.
function coreTypes(obj: GameObject | undefined): readonly string[] {
  return obj?.card_types.core_types ?? [];
}

function primaryColor(obj: GameObject | undefined): string {
  // Engine-provided color array; "Colorless" bucket for empty. Display-only.
  return obj && obj.color.length > 0 ? obj.color[0] : "Colorless";
}

// Stable sort: returns a new array; never mutates the input.
export function orderCards(
  cards: ObjectId[],
  objects: ObjLookup,
  sort: SortKey,
  manaValues: ManaValues,
): ObjectId[] {
  if (sort === "none") return [...cards];
  const keyed = cards.map((id, index) => ({ id, index, obj: objects[id] }));
  keyed.sort((a, b) => {
    let cmp = 0;
    switch (sort) {
      case "name":
        cmp = (a.obj?.name ?? "").localeCompare(b.obj?.name ?? "");
        break;
      case "cmc":
        cmp = (manaValues[a.id] ?? 0) - (manaValues[b.id] ?? 0);
        break;
      case "type":
        cmp = primaryType(a.obj).localeCompare(primaryType(b.obj));
        break;
      case "color":
        cmp = primaryColor(a.obj).localeCompare(primaryColor(b.obj));
        break;
    }
    return cmp !== 0 ? cmp : a.index - b.index; // stable on ties
  });
  return keyed.map((k) => k.id);
}

// Groups while preserving first-appearance order of both groups and members.
export function groupCards(
  ordered: ObjectId[],
  objects: ObjLookup,
  group: GroupKey,
): { key: string; ids: ObjectId[] }[] {
  if (group === "none") return [{ key: "", ids: [...ordered] }];
  const keyOf = (id: ObjectId) =>
    group === "type" ? primaryType(objects[id]) : primaryColor(objects[id]);
  const order: string[] = [];
  const byKey = new Map<string, ObjectId[]>();
  for (const id of ordered) {
    const k = keyOf(id);
    if (!byKey.has(k)) {
      byKey.set(k, []);
      order.push(k);
    }
    byKey.get(k)!.push(id);
  }
  return order.map((k) => ({ key: k, ids: byKey.get(k)! }));
}

// Pure hide-filter: returns the subset of `cards` matching the active filter,
// preserving input order; never mutates. Generic over ObjectId[] + lookup,
// mirroring orderCards/groupCards so every consumer shares one mechanism.
// `"playable"` consults the engine-provided Set — the engine owns legality
// (CR 601/602); the client never re-derives what can be cast.
export function filterCards(
  cards: ObjectId[],
  objects: ObjLookup,
  filter: FilterKey,
  playableIds: ReadonlySet<ObjectId>,
): ObjectId[] {
  // The "none" fast path returns above, so `filter` here is narrowed to the four
  // active dimensions — the switch is exhaustive over that narrowed union.
  if (filter === "none") return [...cards];
  return cards.filter((id) => {
    switch (filter) {
      case "playable":
        return playableIds.has(id);
      case "creatures":
        return coreTypes(objects[id]).includes("Creature");
      case "lands":
        return coreTypes(objects[id]).includes("Land");
      case "nonland":
        return !coreTypes(objects[id]).includes("Land");
    }
  });
}

/**
 * Narrows the visible card list by its engine-provided display name. This is a
 * display-only text filter: it neither decides eligibility nor changes the
 * caller-owned selection.
 */
export function filterCardsByName(
  cards: ObjectId[],
  objects: ObjLookup,
  query: string,
): ObjectId[] {
  const normalizedQuery = query.trim().toLocaleLowerCase();
  if (!normalizedQuery) return [...cards];
  return cards.filter((id) =>
    objects[id]?.name.toLocaleLowerCase().includes(normalizedQuery),
  );
}

export interface OrganizeCardsOptions {
  sort: SortKey;
  filter: FilterKey;
  query: string;
  group: GroupKey;
  /** Engine-provided legal-action Set; never re-derived here. */
  playableIds: ReadonlySet<ObjectId>;
  /** Engine-provided mana values; never re-derived here. */
  manaValues: ManaValues;
}

export interface OrganizedCards {
  filtered: ObjectId[];
  matched: ObjectId[];
  ordered: ObjectId[];
  groups: { key: string; ids: ObjectId[] }[];
}

/**
 * Shared display-only pipeline: filter → name query → sort → group.
 * Never changes the input order or the caller-owned selection.
 */
export function organizeCards(
  cards: ObjectId[],
  objects: ObjLookup,
  options: OrganizeCardsOptions,
): OrganizedCards {
  const filtered = filterCards(cards, objects, options.filter, options.playableIds);
  const matched = filterCardsByName(filtered, objects, options.query);
  const ordered = orderCards(matched, objects, options.sort, options.manaValues);
  const groups = groupCards(ordered, objects, options.group);
  return { filtered, matched, ordered, groups };
}

export function applyBulk(
  action: "all" | "invert" | "clear",
  ordered: ObjectId[],
  value: Set<ObjectId>,
  cap: number,
): Set<ObjectId> {
  if (action === "clear") return new Set();
  if (action === "all") return new Set(ordered.slice(0, cap));
  // invert: complement within `ordered`, truncated to cap in display order.
  const complement = ordered.filter((id) => !value.has(id));
  return new Set(complement.slice(0, cap));
}

export function rangeAdd(
  ordered: ObjectId[],
  fromIdx: number,
  toIdx: number,
  value: Set<ObjectId>,
  cap: number,
): Set<ObjectId> {
  // Clamp both endpoints into [0, maxIdx] before iterating. A stale shift anchor
  // or an unmapped (-1) ordered-index must never index out of bounds — `ordered`
  // is a dense ObjectId[], so clamped access can't yield `undefined` and pollute
  // the set, which would fail the engine's set-membership check on dispatch.
  const maxIdx = ordered.length - 1;
  if (maxIdx < 0) return new Set(value);
  const clampedFrom = Math.max(0, Math.min(maxIdx, fromIdx));
  const clampedTo = Math.max(0, Math.min(maxIdx, toIdx));
  const lo = Math.min(clampedFrom, clampedTo);
  const hi = Math.max(clampedFrom, clampedTo);
  const next = new Set(value);
  for (let i = lo; i <= hi && next.size < cap; i++) {
    next.add(ordered[i]);
  }
  return next;
}
